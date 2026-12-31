using System;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;

namespace DeskPilot
{
    public partial class MainWindow
    {
        /// <summary>
        /// Zero-Lag Lume-style Desktop Beauty router:
        /// - "catalog": Pure 4x2 CardGrid (8 beauty modules, in-place 0.1ms switch toggling — ZERO tab rebuild lag!)
        /// - "widgets": Full 4x3 CardGrid of 12 Desktop Widgets matching Fig 5 (时间/日历/天气/待办/黄历/性能/音乐/频谱/番茄钟/时光/倒数日/图标收纳)
        /// All fine-grained skin/parameter settings live cleanly in Tab 9 (设置).
        /// </summary>
        private UIElement BuildLumeBeautyRouterView()
        {
            if (_engine.Config.QuickHide == null) _engine.Config.QuickHide = new DesktopQuickHideConfig();
            if (_engine.Config.RadialMenu == null) _engine.Config.RadialMenu = new RadialMenuConfig();
            if (_engine.Config.Widgets == null) _engine.Config.Widgets = new DesktopWidgetsConfig();
            if (_engine.Config.Organizer == null) _engine.Config.Organizer = new DesktopOrganizerConfig();
            if (_engine.Config.TopSystemBar == null) _engine.Config.TopSystemBar = new TopSystemBarConfig();
            if (_engine.Config.DynamicIsland == null) _engine.Config.DynamicIsland = new DynamicIslandConfig();

            string page = string.IsNullOrEmpty(_beautySubPage) ? "catalog" : _beautySubPage;
            if (page == "widgets") return BuildWidgetsCatalogView();
            if (page == "studio") return BuildWidgetStudioView(true);
            return BuildLumeBeautyCatalogView();
        }

        private UIElement BuildLumeBeautyCatalogView()
        {
            var tb = _engine.Config.TaskbarBeauty;
            var dock = _engine.Config.Dock;
            var topBar = _engine.Config.TopSystemBar;
            var qh = _engine.Config.QuickHide;
            var rm = _engine.Config.RadialMenu;
            var island = _engine.Config.DynamicIsland;

            var grid = new UniformGrid
            {
                Columns = 4,
                VerticalAlignment = VerticalAlignment.Top,
                Margin = new Thickness(-8, 4, -8, 16)
            };

            // 1. Taskbar — in-place zero-lag toggle!
            grid.Children.Add(MakeLumeLaunchCard(
                "任务栏美化",
                "任务栏全透明、磨砂、图标居中与自动隐藏",
                tb.Enabled, true,
                delegate(bool on)
                {
                    tb.Enabled = on;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    SetStatus(on ? "已启动任务栏美化" : "已关闭任务栏美化并还原系统默认");
                },
                null,
                delegate { OpenSettingsSection("taskbar"); }));

            // 2. Dock — supports Liquid Glass / Native Reflection / Aurora / Obsidian / Crystal
            grid.Children.Add(MakeLumeLaunchCard(
                "Dock 栏美化",
                "真·液态玻璃、原生倒影、极光与黑曜多皮肤，含启动台与控制中心",
                dock.Enabled, true,
                delegate(bool on)
                {
                    dock.Enabled = on;
                    if (on && string.IsNullOrEmpty(dock.Style)) dock.Style = "liquid";
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    SetStatus(on ? "已启动 Dock 悬浮栏" : "已关闭 Dock 悬浮栏");
                },
                null,
                delegate { OpenSettingsSection("dock"); }));

            // 3. Top Native System Bar
            grid.Children.Add(MakeLumeLaunchCard(
                "顶部系统条",
                "顶部原生系统图标胶囊，支持液态玻璃与原生倒影皮肤",
                topBar.Enabled, true,
                delegate(bool on)
                {
                    topBar.Enabled = on;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    SetStatus(on ? "已启动顶部原生系统条" : "已关闭顶部系统条");
                },
                null,
                delegate { OpenSettingsSection("topbar"); }));

            // 4. Top Dynamic Island Super Console (Fig 4!)
            grid.Children.Add(MakeLumeLaunchCard(
                "顶部灵动岛",
                "顶部可展开超级控制台：音乐、天气、月历、待办、大时钟与性能三环",
                island.Enabled, true,
                delegate(bool on)
                {
                    island.Enabled = on;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    SetStatus(on ? "已开启顶部灵动岛（点击顶部胶囊可展开完整仪表台）" : "已关闭顶部灵动岛");
                },
                null,
                delegate { OpenSettingsSection("island"); }));

            // 5. Icon Hiding
            grid.Children.Add(MakeLumeLaunchCard(
                "图标隐藏",
                "双击桌面空白处一键隐图标与分区，纯净赏壁纸",
                qh.Enabled, true,
                delegate(bool on)
                {
                    qh.Enabled = on;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    SetStatus(on ? "已启用双击桌面空白处显隐图标" : "已关闭图标智能隐藏");
                },
                null,
                delegate { OpenSettingsSection("quickhide"); }));

            // 6. Liquid Radial Menu
            string rmDesc = rm.Enabled
                ? string.Format("按 {0} 呼出真·液态玻璃 6 扇区快捷轮盘（{1}）", rm.Hotkey ?? "Alt+W", Program.IsRadialHotkeyRegistered ? "已生效" : "待调整")
                : "热键呼出真·液态玻璃轮盘，直达截屏翻译与排布";
            grid.Children.Add(MakeLumeLaunchCard(
                "液态轮盘",
                rmDesc,
                rm.Enabled, true,
                delegate(bool on)
                {
                    rm.Enabled = on;
                    _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    SetStatus(on ? ("已启用液态轮盘（快捷键 " + (rm.Hotkey ?? "Alt+W") + "）") : "已关闭液态轮盘");
                },
                null,
                delegate { OpenSettingsSection("radial"); }));

            // 7. Launchpad — direct one-click launch card!
            grid.Children.Add(MakeLumeLaunchCard(
                "桌面启动台",
                "液态玻璃全屏应用启动台，支持快速检索与固定应用",
                false, false,
                null,
                delegate { Program.TriggerLaunchpadNow(); },
                null,
                "立即呼出 →"));

            // 8. Desktop Widgets — drills into clean 4x3 full 12-widget catalog (Fig 5)!
            int activeWidgets = CountEnabledWidgets(_engine.Config.Widgets, _engine.Config.Organizer);
            grid.Children.Add(MakeLumeLaunchCard(
                "桌面组件",
                activeWidgets > 0
                    ? string.Format("已开启 {0} 个组件 · 点击进入 12 款组件全矩阵", activeWidgets)
                    : "时间、日历、天气、待办、黄历、性能、音乐、频谱、番茄钟、时光、倒数日、图标收纳",
                false, false,
                null,
                delegate { _beautySubPage = "widgets"; RenderActiveTab(); },
                delegate { OpenSettingsSection("widgets"); },
                "打开组件 →"));

            var outerStack = new StackPanel();
            var wg = _engine.Config.Widgets;

            // Clean one-click global skin switch strip directly accessible in Beauty tab
            var skinStrip = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.IsDay(GlassMode) ? UiTheme.BrushHex("#F1F5F9") : UiTheme.BrushHex("#171920", 220),
                BorderBrush = UiTheme.IsDay(GlassMode) ? UiTheme.BrushHex("#E2E8F0") : UiTheme.BrushHex("#FFFFFF", 18),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 9, 14, 9),
                Margin = new Thickness(0, 2, 0, 10)
            };
            var sDock = new DockPanel();
            var sBtns = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            string curGlobalSkin = LiquidGlassChrome.NormalizeSkin(wg.MaterialStyle);
            var globalSkins = new[]
            {
                Tuple.Create("liquid", "真·液态玻璃"),
                Tuple.Create("aurora", "极光冰晶"),
                Tuple.Create("obsidian", "深空黑曜"),
                Tuple.Create("crystal", "纯透水晶")
            };
            foreach (var sk in globalSkins)
            {
                string skId = sk.Item1;
                string skName = sk.Item2;
                bool active = string.Equals(curGlobalSkin, skId, StringComparison.OrdinalIgnoreCase);
                var btn = MakeActionBtn(skName, active ? "#0284C7" : "#1E293B", "#FFFFFF", delegate
                {
                    ApplyGlobalGlassSkin(skId, false);
                });
                btn.Padding = new Thickness(10, 4, 10, 4);
                btn.Margin = new Thickness(6, 0, 0, 0);
                sBtns.Children.Add(btn);
            }
            var syncAllBtn = MakeActionBtn("全站含 Dock 同步当前皮肤", "#0F766E", "#FFFFFF", delegate
            {
                ApplyGlobalGlassSkin(curGlobalSkin, true);
            });
            syncAllBtn.Padding = new Thickness(10, 4, 10, 4);
            syncAllBtn.Margin = new Thickness(8, 0, 0, 0);
            sBtns.Children.Add(syncAllBtn);
            DockPanel.SetDock(sBtns, Dock.Right);
            sDock.Children.Add(sBtns);

            sDock.Children.Add(new TextBlock
            {
                Text = "全局光学皮肤（自动同步非倒影玻璃组件；保留原生倒影可选）",
                FontSize = 12,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center
            });
            skinStrip.Child = sDock;
            outerStack.Children.Add(skinStrip);
            outerStack.Children.Add(grid);

            var sv = new ScrollViewer
            {
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                Content = outerStack
            };
            sv.SizeChanged += delegate
            {
                double w = sv.ViewportWidth > 0 ? sv.ViewportWidth : sv.ActualWidth;
                if (w > 100) grid.Columns = Math.Max(2, Math.Min(4, (int)Math.Floor((w + 16) / 255)));
            };
            return sv;
        }

        private void ApplyGlobalGlassSkin(string skinId, bool syncAll)
        {
            string norm = DeskPilotConfig.NormalizeGlobalSkin(skinId);
            var cfg = _engine.Config;
            if (cfg.Widgets == null) cfg.Widgets = new DesktopWidgetsConfig();
            if (cfg.RadialMenu == null) cfg.RadialMenu = new RadialMenuConfig();
            if (cfg.DynamicIsland == null) cfg.DynamicIsland = new DynamicIslandConfig();
            if (cfg.Dock == null) cfg.Dock = new DockBarConfig();
            if (cfg.TopSystemBar == null) cfg.TopSystemBar = new TopSystemBarConfig();
            if (cfg.ClipboardHistory == null) cfg.ClipboardHistory = new ClipboardHistoryConfig();
            if (cfg.QuickSearch == null) cfg.QuickSearch = new QuickSearchConfig();

            // Atomic visual-only update: NEVER touch any zone/widget/dock/topbar position or size fields
            cfg.GlobalSkin = norm;
            cfg.ZoneFrameStyle = norm;
            cfg.Widgets.MaterialStyle = norm;
            cfg.RadialMenu.MaterialStyle = norm;
            cfg.DynamicIsland.Skin = norm;
            cfg.ClipboardHistory.MaterialStyle = norm;
            cfg.QuickSearch.MaterialStyle = norm;

            bool dockIsReflection = string.Equals(cfg.Dock.Style, "reflection", StringComparison.OrdinalIgnoreCase);
            bool topBarIsReflection = string.Equals(cfg.TopSystemBar.Style, "reflection", StringComparison.OrdinalIgnoreCase);
            if (syncAll || !dockIsReflection)
            {
                cfg.Dock.Style = norm;
                if (syncAll) cfg.Dock.ShowReflection = false;
            }
            if (syncAll || !topBarIsReflection)
            {
                cfg.TopSystemBar.Style = norm;
                if (syncAll) cfg.TopSystemBar.ShowReflection = false;
            }

            bool hostConnected = Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected;
            if (hostConnected)
            {
                _engine.SaveConfig();
                TriggerBeautyAndWidgetSync();
                _onSyncZoneFrames?.Invoke();
                Program.RequestHostRefreshGlass();
            }
            else
            {
                _engine.SaveConfigAsync();
                Program.RefreshAllLiquidGlassNow();
                TriggerBeautyAndWidgetSync();
                _onSyncZoneFrames?.Invoke();
            }
            RenderActiveTab();
            SetStatus("全局光学皮肤已切换为：" + DescribeMaterialName(norm));
        }

        private static string DescribeMaterialName(string style)
        {
            switch (DeskPilotConfig.NormalizeGlobalSkin(style))
            {
                case "aurora": return "极光冰晶";
                case "crystal": return "清透水晶";
                case "obsidian": return "黑曜石";
                case "frosted": return "柔雾磨砂";
                case "minimal": return "极简轻框";
                case "hairline": return "极细光边";
                case "hud": return "战术 HUD";
                default: return "液态玻璃";
            }
        }

        /// <summary>
        /// Full 4x3 Desktop Widgets Matrix matching Fig 5 (12 cards, zero-lag in-place toggling!):
        /// Row 1: 时间 | 日历 | 天气 | 待办清单
        /// Row 2: 黄历 | 性能 | 桌面音乐 | 音频频谱
        /// Row 3: 番茄钟 | 时光 | 倒数日 | 图标收纳
        /// </summary>
        private UIElement BuildWidgetsCatalogView()
        {
            var wg = _engine.Config.Widgets;
            var org = _engine.Config.Organizer;
            var wgGrid = new UniformGrid
            {
                Columns = 4,
                VerticalAlignment = VerticalAlignment.Top,
                Margin = new Thickness(-8, 4, -8, 16)
            };

            // Row 1
            wgGrid.Children.Add(MakeLumeLaunchCard("时间", "在桌面显示时间，提供样式一、样式二、样式三三种样式。", wg.ClockEnabled, true,
                delegate(bool on) { wg.ClockEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));
            wgGrid.Children.Add(MakeLumeLaunchCard("日历", "在桌面显示月视图日历，支持切月并高亮今日日期。", wg.CalendarEnabled, true,
                delegate(bool on) { wg.CalendarEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));
            wgGrid.Children.Add(MakeLumeLaunchCard("天气", "在桌面显示当前天气、温度与高低温范围。", wg.WeatherEnabled, true,
                delegate(bool on) { wg.WeatherEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));
            wgGrid.Children.Add(MakeLumeLaunchCard("待办清单", "在桌面管理今日待办，支持勾选、新增和删除，联动灵动岛。", wg.TodoEnabled, true,
                delegate(bool on) { wg.TodoEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));

            // Row 2
            wgGrid.Children.Add(MakeLumeLaunchCard("黄历", "在桌面显示精准农历干支生肖与每日宜忌。", wg.AlmanacEnabled, true,
                delegate(bool on) { wg.AlmanacEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));
            wgGrid.Children.Add(MakeLumeLaunchCard("性能", "在桌面三环仪表查看 CPU、GPU、内存与实时网速。", wg.PerfEnabled, true,
                delegate(bool on) { wg.PerfEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));
            wgGrid.Children.Add(MakeLumeLaunchCard("桌面音乐", "显示 Windows 正在播放的媒体，支持播放、暂停与切歌。", wg.MediaEnabled, true,
                delegate(bool on) { wg.MediaEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));
            wgGrid.Children.Add(MakeLumeLaunchCard("音频频谱", "跟随电脑正在播放的声音，在桌面显示彩色音频频谱。", wg.SpectrumEnabled, true,
                delegate(bool on) { wg.SpectrumEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));

            // Row 3
            wgGrid.Children.Add(MakeLumeLaunchCard("番茄钟", "用番茄工作法计时：专注、短休息、长休息三阶段。", wg.PomodoroEnabled, true,
                delegate(bool on) { wg.PomodoroEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));
            wgGrid.Children.Add(MakeLumeLaunchCard("时光", "把自己的照片放在桌面轮流展示，点击切换下一张。", wg.PhotoEnabled, true,
                delegate(bool on) { wg.PhotoEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));
            wgGrid.Children.Add(MakeLumeLaunchCard("倒数日", "倒数到一个日子，或正数纪念日：节日、生日、目标。", wg.CountdownEnabled, true,
                delegate(bool on) { wg.CountdownEnabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("widgets"); }));
            wgGrid.Children.Add(MakeLumeLaunchCard("图标收纳", "联动桌面分区子页与总区域汇总，集中收纳应用与文件。", org.Enabled, true,
                delegate(bool on) { org.Enabled = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                null, delegate { OpenSettingsSection("zones"); }));

            var studioBanner = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.IsDay(GlassMode) ? UiTheme.BrushHex("#EFF6FF") : UiTheme.BrushHex("#171920", 220),
                BorderBrush = UiTheme.IsDay(GlassMode) ? UiTheme.BrushHex("#93C5FD") : UiTheme.BrushHex("#8B5CF6", 90),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 10, 14, 10),
                Margin = new Thickness(0, 2, 0, 10)
            };
            var sbDock = new DockPanel();
            var openStudioBtn = MakeActionBtn("✨ 去 AI 工具生成新组件 →", "#7C3AED", "#FFFFFF", delegate
            {
                OpenAiToolGenerator(null);
            });
            openStudioBtn.Padding = new Thickness(12, 6, 12, 6);
            DockPanel.SetDock(openStudioBtn, Dock.Right);
            sbDock.Children.Add(openStudioBtn);
            sbDock.Children.Add(new TextBlock
            {
                Text = "AI 一句话出工具（零 WebView · QuickJS 隔离沙箱 · 保存后自动同步到下方）",
                FontSize = 12,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                TextTrimming = TextTrimming.CharacterEllipsis
            });
            studioBanner.Child = sbDock;

            var catalogStack = new StackPanel();
            catalogStack.Children.Add(studioBanner);

            // Real-time synced user AI custom tools section!
            var customPackages = CustomWidgetStudioService.LoadAllPackages(_engine.DataDir);
            UniformGrid customGrid = null;
            if (customPackages.Count > 0)
            {
                catalogStack.Children.Add(new TextBlock
                {
                    Text = string.Format("✨ 我的 AI 自建工具（{0} 款 · 来自「AI 工具 → 一句话出工具」）", customPackages.Count),
                    FontSize = 13,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgPrimary(GlassMode),
                    Margin = new Thickness(2, 4, 0, 6)
                });
                customGrid = new UniformGrid
                {
                    Columns = 4,
                    VerticalAlignment = VerticalAlignment.Top,
                    Margin = new Thickness(-8, 0, -8, 12)
                };
                for (int i = 0; i < customPackages.Count; i++)
                {
                    CustomWidgetPackage cap = customPackages[i];
                    if (cap == null || cap.Manifest == null) continue;
                    bool isOn = cap.Meta != null && cap.Meta.Enabled;
                    string title = "✨ " + (string.IsNullOrWhiteSpace(cap.Manifest.Name) ? cap.Manifest.Id : cap.Manifest.Name);
                    string desc = string.IsNullOrWhiteSpace(cap.Manifest.Description)
                        ? "AI 生成的液态玻璃自定义小工具"
                        : cap.Manifest.Description;
                    customGrid.Children.Add(MakeLumeLaunchCard(
                        title,
                        desc,
                        isOn,
                        true,
                        delegate(bool on)
                        {
                            if (cap.Meta == null) cap.Meta = new CustomWidgetUserMeta();
                            cap.Meta.Enabled = on;
                            CustomWidgetStudioService.SaveMetaOnly(_engine.DataDir, cap);
                            TriggerBeautyAndWidgetSync();
                            SetStatus(on ? ("已贴到桌面：" + cap.Manifest.Name) : ("已从桌面收起：" + cap.Manifest.Name));
                        },
                        null,
                        delegate { OpenAiToolGenerator(cap.Manifest.Id); }));
                }
                catalogStack.Children.Add(customGrid);

                catalogStack.Children.Add(new TextBlock
                {
                    Text = "系统内置桌面组件",
                    FontSize = 13,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    Margin = new Thickness(2, 2, 0, 4)
                });
            }

            catalogStack.Children.Add(wgGrid);

            var sv = new ScrollViewer
            {
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                Content = catalogStack
            };
            sv.SizeChanged += delegate
            {
                double w = sv.ViewportWidth > 0 ? sv.ViewportWidth : sv.ActualWidth;
                if (w > 100)
                {
                    int cols = Math.Max(2, Math.Min(4, (int)Math.Floor((w + 16) / 245)));
                    wgGrid.Columns = cols;
                    if (customGrid != null) customGrid.Columns = cols;
                }
            };
            return WrapWithBackHeader("桌面组件", sv, delegate { OpenSettingsSection("widgets"); });
        }

        private Border MakeLumeLaunchCard(
            string title,
            string description,
            bool isOn,
            bool hasToggle,
            Action<bool> onToggle,
            Action onLaunch,
            Action onOpenSettings,
            string actionHint = "进入 →")
        {
            bool day = UiTheme.IsDay(GlassMode);
            Brush cardBg;
            if (day)
            {
                cardBg = Brushes.White;
            }
            else
            {
                var g = new LinearGradientBrush { StartPoint = new Point(0.5, 0), EndPoint = new Point(0.5, 1) };
                g.GradientStops.Add(new GradientStop(Color.FromRgb(36, 37, 41), 0.0));
                g.GradientStops.Add(new GradientStop(Color.FromRgb(29, 30, 32), 0.23));
                g.GradientStops.Add(new GradientStop(Color.FromRgb(24, 24, 26), 0.54));
                g.GradientStops.Add(new GradientStop(Color.FromRgb(17, 17, 19), 1.0));
                g.Freeze();
                cardBg = g;
            }

            Brush restBorder = day ? UiTheme.BrushHex("#E1E1E6") : UiTheme.BrushHex("#FFFFFF", 16);
            Brush hoverBorder = day ? UiTheme.BrushHex("#0A84FF", 160) : UiTheme.BrushHex("#DCDCDC", 110);

            var card = new Border
            {
                Height = 148,
                CornerRadius = new CornerRadius(16),
                Background = cardBg,
                BorderBrush = restBorder,
                BorderThickness = new Thickness(1),
                Margin = new Thickness(8),
                Padding = new Thickness(18, 15, 18, 14),
                Cursor = Cursors.Hand
            };

            var grid = new Grid();
            grid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
            grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

            var textStack = new StackPanel();
            textStack.Children.Add(new TextBlock
            {
                Text = title,
                FontSize = 15.2,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.FgPrimary(GlassMode)
            });
            textStack.Children.Add(new TextBlock
            {
                Text = description,
                FontSize = 12,
                Foreground = UiTheme.FgSecondary(GlassMode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 7, 0, 0)
            });
            Grid.SetRow(textStack, 0);
            grid.Children.Add(textStack);

            var bottomRow = new DockPanel { LastChildFill = false };
            if (onOpenSettings != null)
            {
                var gear = new TextBlock
                {
                    Text = "参数设置",
                    FontSize = 11,
                    Foreground = UiTheme.FgMuted(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center,
                    Cursor = Cursors.Hand,
                    ToolTip = "在设置页中调整皮肤与详细参数"
                };
                gear.MouseEnter += delegate { gear.Foreground = UiTheme.FgAccent(GlassMode); };
                gear.MouseLeave += delegate { gear.Foreground = UiTheme.FgMuted(GlassMode); };
                gear.MouseLeftButtonUp += delegate(object s, MouseButtonEventArgs ev)
                {
                    ev.Handled = true;
                    onOpenSettings();
                };
                DockPanel.SetDock(gear, Dock.Left);
                bottomRow.Children.Add(gear);
            }

            bool liveState = isOn;
            Action<bool> syncSwitch = null;

            if (hasToggle)
            {
                var sw = MakeLumeSwitch(liveState, delegate(bool next)
                {
                    liveState = next;
                    if (onToggle != null) onToggle(liveState);
                }, out syncSwitch);
                DockPanel.SetDock(sw, Dock.Right);
                bottomRow.Children.Add(sw);
            }
            else
            {
                var arrow = new TextBlock
                {
                    Text = actionHint,
                    FontSize = 11.5,
                    Foreground = UiTheme.FgAccent(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center
                };
                DockPanel.SetDock(arrow, Dock.Right);
                bottomRow.Children.Add(arrow);
            }
            Grid.SetRow(bottomRow, 1);
            grid.Children.Add(bottomRow);

            card.Child = grid;
            card.MouseEnter += delegate { card.BorderBrush = hoverBorder; };
            card.MouseLeave += delegate { card.BorderBrush = restBorder; };
            card.MouseLeftButtonUp += delegate(object s, MouseButtonEventArgs ev)
            {
                if (ev.Handled) return;
                if (hasToggle && onToggle != null)
                {
                    liveState = !liveState;
                    if (syncSwitch != null) syncSwitch(liveState);
                    onToggle(liveState);
                }
                else if (onLaunch != null)
                {
                    onLaunch();
                }
            };
            return card;
        }

        private UIElement WrapWithBackHeader(string title, UIElement body, Action onOpenSettings = null)
        {
            var grid = new Grid();
            grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            grid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

            var header = new DockPanel { Margin = new Thickness(0, 2, 0, 12) };
            if (onOpenSettings != null)
            {
                var cfgBtn = MakeActionBtn("皮肤与组件参数设置", "#1E293B", "#E2E8F0", onOpenSettings);
                cfgBtn.Padding = new Thickness(11, 5, 11, 5);
                cfgBtn.Margin = new Thickness(0);
                DockPanel.SetDock(cfgBtn, Dock.Right);
                header.Children.Add(cfgBtn);
            }
            var left = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            left.Children.Add(MakeCircleBackButton(delegate
            {
                _beautySubPage = "catalog";
                RenderActiveTab();
            }));
            left.Children.Add(new TextBlock
            {
                Text = title,
                FontSize = 18,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(12, 0, 0, 0)
            });
            header.Children.Add(left);

            Grid.SetRow(header, 0);
            grid.Children.Add(header);

            Grid.SetRow(body, 1);
            grid.Children.Add(body);
            return grid;
        }

        private Border MakeCircleBackButton(Action onClick)
        {
            bool day = UiTheme.IsDay(GlassMode);
            var btn = new Border
            {
                Width = 34,
                Height = 34,
                CornerRadius = new CornerRadius(17),
                Background = day ? UiTheme.BrushHex("#E8E8ED") : UiTheme.BrushHex("#FFFFFF", 18),
                Cursor = Cursors.Hand,
                ToolTip = "返回上一级",
                Child = new TextBlock
                {
                    Text = "←",
                    FontSize = 15,
                    FontWeight = FontWeights.Bold,
                    Foreground = UiTheme.FgPrimary(GlassMode),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                }
            };
            btn.MouseEnter += delegate { btn.Background = day ? UiTheme.BrushHex("#DCDCE3") : UiTheme.BrushHex("#FFFFFF", 36); };
            btn.MouseLeave += delegate { btn.Background = day ? UiTheme.BrushHex("#E8E8ED") : UiTheme.BrushHex("#FFFFFF", 18); };
            btn.MouseLeftButtonUp += delegate { if (onClick != null) onClick(); };
            return btn;
        }

        private void TriggerBeautyAndWidgetSync()
        {
            if (_onSyncBeauty != null) _onSyncBeauty();
            if (_onRefreshTray != null) _onRefreshTray();
        }
    }
}
