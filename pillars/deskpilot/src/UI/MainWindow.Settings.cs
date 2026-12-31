using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private string _dockSettingsSubTab = "layout";   // "layout" | "motion" | "items"
        private string _topBarSettingsSubTab = "layout"; // "layout" | "motion"
        private string _lastRenderedSettingsSection = "";

        private sealed class SettingsNavEntry
        {
            public string Key;
            public string Group;
            public string Title;
            public string Subtitle;
            public string Keywords;
            public string IconGeom;
            public string AccentHex;
            public Func<bool?> StatusGetter;
            public Func<string> BadgeTextGetter;
        }

        private static string NormalizeSettingsSection(string section)
        {
            if (string.IsNullOrEmpty(section)) return "global_skin";
            string s = section.Trim().ToLowerInvariant();
            if (s == "skin" || s == "global") return "global_skin";
            if (s == "beauty") return "taskbar";
            if (s == "quick") return "zones";
            if (s == "general") return "theme";
            return s;
        }

        private List<SettingsNavEntry> GetSettingsNavEntries()
        {
            var cfg = _engine.Config;
            string activeGlobalSkinName = DescribeMaterialName(cfg.GlobalSkin);
            return new List<SettingsNavEntry>
            {
                new SettingsNavEntry
                {
                    Key = "global_skin",
                    Group = "全局风格",
                    Title = "全局风格与皮肤",
                    Subtitle = "当前皮肤：" + activeGlobalSkinName + " · 一键联动全站光学玻璃与壁纸折射",
                    Keywords = "全局 皮肤 风格 global skin 极光 冰晶 液态玻璃 清透 水晶 黑曜石 柔雾 磨砂 极简 折射 画质",
                    IconGeom = "M 8,1.2 L 10.1,5.6 L 14.8,6.3 L 11.4,9.6 L 12.2,14.3 L 8,12.1 L 3.8,14.3 L 4.6,9.6 L 1.2,6.3 L 5.9,5.6 Z",
                    AccentHex = "#38BDF8",
                    BadgeTextGetter = delegate { return DescribeMaterialName(cfg.GlobalSkin); }
                },
                new SettingsNavEntry
                {
                    Key = "taskbar",
                    Group = "桌面栏与悬浮岛",
                    Title = "原生任务栏",
                    Subtitle = "全透明、毛玻璃、图标居中与自动隐藏接管",
                    Keywords = "任务栏 taskbar 透明 毛玻璃 亚克力 居中 自动隐藏 搜索框 任务视图 对比色 贴边 游戏",
                    IconGeom = "M 2,10 L 14,10 L 14,13.5 L 2,13.5 Z M 2,2.5 L 14,2.5 L 14,8.5 L 2,8.5 Z",
                    AccentHex = "#38BDF8",
                    StatusGetter = delegate { return cfg.TaskbarBeauty != null && cfg.TaskbarBeauty.Enabled; }
                },
                new SettingsNavEntry
                {
                    Key = "dock",
                    Group = "桌面栏与悬浮岛",
                    Title = "底部悬浮 Dock",
                    Subtitle = "多皮肤悬浮快捷栏、波浪动效、镜面倒影与应用固定",
                    Keywords = "dock 悬浮栏 底部 皮肤 液态玻璃 倒影 悬停 波浪 放大 图标 固定 分隔线 倾斜 气泡",
                    IconGeom = "M 1.5,10.5 L 14.5,10.5 Q 15.5,10.5 15.5,11.8 L 15.5,13 Q 15.5,14 14.5,14 L 1.5,14 Q 0.5,14 0.5,13 L 0.5,11.8 Q 0.5,10.5 1.5,10.5 Z M 3.5,6.5 L 5.5,6.5 L 5.5,8.5 L 3.5,8.5 Z M 7,5.5 L 9,5.5 L 9,8.5 L 7,8.5 Z M 10.5,6.5 L 12.5,6.5 L 12.5,8.5 L 10.5,8.5 Z",
                    AccentHex = "#6366F1",
                    StatusGetter = delegate { return cfg.Dock != null && cfg.Dock.Enabled; }
                },
                new SettingsNavEntry
                {
                    Key = "topbar",
                    Group = "桌面栏与悬浮岛",
                    Title = "顶部系统条",
                    Subtitle = "收纳此电脑、用户目录、回收站、控制面板与网络",
                    Keywords = "顶部 系统条 topbar 此电脑 回收站 控制面板 网络 隐藏大图标 倾斜 倒影 悬停 归位 气泡",
                    IconGeom = "M 2,2 L 14,2 Q 15,2 15,3.2 L 15,4.8 Q 15,6 14,6 L 2,6 Q 1,6 1,4.8 L 1,3.2 Q 1,2 2,2 Z M 2,8.5 L 14,8.5 L 14,13.5 L 2,13.5 Z",
                    AccentHex = "#0EA5E9",
                    StatusGetter = delegate { return cfg.TopSystemBar != null && cfg.TopSystemBar.Enabled; }
                },
                new SettingsNavEntry
                {
                    Key = "island",
                    Group = "桌面栏与悬浮岛",
                    Title = "顶部灵动岛",
                    Subtitle = "顶部可展开超级控制台：音乐、天气、日历、待办与性能环",
                    Keywords = "灵动岛 island 音乐 天气 日历 待办 时钟 性能 皮肤",
                    IconGeom = "M 4,4.5 L 12,4.5 A 3,3 0 0 1 12,10.5 L 4,10.5 A 3,3 0 0 1 4,4.5 Z M 10.5,7.5 A 1.1,1.1 0 1 0 12.7,7.5 A 1.1,1.1 0 1 0 10.5,7.5 Z",
                    AccentHex = "#A855F7",
                    StatusGetter = delegate { return cfg.DynamicIsland != null && cfg.DynamicIsland.Enabled; }
                },
                new SettingsNavEntry
                {
                    Key = "zones",
                    Group = "桌面空间与交互",
                    Title = "分区边框与收纳盒",
                    Subtitle = "桌面分区光学边框皮肤与图标收纳盒位置重置",
                    Keywords = "分区 边框 皮肤 液态玻璃 黑曜 隐框 收纳盒 位置 重置",
                    IconGeom = "M 2,2 L 7,2 L 7,7 L 2,7 Z M 9,2 L 14,2 L 14,7 L 9,7 Z M 2,9 L 7,9 L 7,14 L 2,14 Z M 9,9 L 14,9 L 14,14 L 9,14 Z",
                    AccentHex = "#14B8A6",
                    StatusGetter = delegate { return cfg.ShowDesktopZoneFrames || (cfg.Organizer != null && cfg.Organizer.Enabled); }
                },
                new SettingsNavEntry
                {
                    Key = "quickhide",
                    Group = "桌面空间与交互",
                    Title = "桌面图标隐藏",
                    Subtitle = "双击桌面空白处或空闲后一键隐藏图标，纯净赏壁纸",
                    Keywords = "图标 隐藏 双击 空闲 壁纸 自动隐藏 桌面",
                    IconGeom = "M 1.5,8 Q 8,2.5 14.5,8 Q 8,13.5 1.5,8 Z M 6.2,8 A 1.8,1.8 0 1 0 9.8,8 A 1.8,1.8 0 1 0 6.2,8 Z",
                    AccentHex = "#F59E0B",
                    StatusGetter = delegate { return cfg.QuickHide != null && cfg.QuickHide.Enabled; }
                },
                new SettingsNavEntry
                {
                    Key = "radial",
                    Group = "桌面空间与交互",
                    Title = "液态快捷轮盘",
                    Subtitle = "全局热键在鼠标处呼出 6 扇区快捷操作环",
                    Keywords = "轮盘 radial 快捷键 热键 alt 皮肤 呼出 扇区",
                    IconGeom = "M 8,1.5 A 6.5,6.5 0 1 0 8,14.5 A 6.5,6.5 0 1 0 8,1.5 Z M 8,5.5 A 2.5,2.5 0 1 0 8,10.5 A 2.5,2.5 0 1 0 8,5.5 Z",
                    AccentHex = "#EC4899",
                    StatusGetter = delegate { return cfg.RadialMenu != null && cfg.RadialMenu.Enabled; }
                },
                new SettingsNavEntry
                {
                    Key = "clipboard",
                    Group = "桌面空间与交互",
                    Title = "剪贴板历史",
                    Subtitle = "液态玻璃剪贴板、图片 LRU 预算、敏感过滤与一键回贴",
                    Keywords = "剪贴板 clipboard 历史 alt+v 回贴 置顶 隐私 dpapi 过滤 图片",
                    IconGeom = "M 5,2 L 11,2 L 11,4 L 13,4 L 13,14 L 3,14 L 3,4 L 5,4 Z M 6,1.5 L 10,1.5 L 10,3.5 L 6,3.5 Z",
                    AccentHex = "#0EA5E9",
                    StatusGetter = delegate { return cfg.ClipboardHistory != null && cfg.ClipboardHistory.Enabled; }
                },
                new SettingsNavEntry
                {
                    Key = "quicksearch",
                    Group = "桌面空间与交互",
                    Title = "全局秒搜",
                    Subtitle = "原生 IPC 联动 Everything 全盘秒搜，缺失时本地降级",
                    Keywords = "搜索 秒搜 everything alt+d ipc 文件 文件夹 启动 检索",
                    IconGeom = "M 6.5,2 A 4.5,4.5 0 1 0 6.5,11 A 4.5,4.5 0 1 0 6.5,2 Z M 10,10 L 14,14",
                    AccentHex = "#10B981",
                    StatusGetter = delegate { return cfg.QuickSearch != null && cfg.QuickSearch.Enabled; }
                },
                new SettingsNavEntry
                {
                    Key = "widgets",
                    Group = "组件与视觉",
                    Title = "桌面组件与材质",
                    Subtitle = "12 款桌面组件全局光学皮肤、折射效果与个性化参数",
                    Keywords = "组件 材质 折射 斯涅尔 时间 样式 天气 城市 时光 相册 照片 倒数日 皮肤",
                    IconGeom = "M 8,1.5 L 14.5,5 L 8,8.5 L 1.5,5 Z M 1.5,8.2 L 8,11.7 L 14.5,8.2 M 1.5,11.2 L 8,14.7 L 14.5,11.2",
                    AccentHex = "#8B5CF6",
                    BadgeTextGetter = delegate
                    {
                        int n = CountEnabledWidgets(cfg.Widgets, cfg.Organizer);
                        return n > 0 ? (n + " 开") : "未开";
                    }
                },
                new SettingsNavEntry
                {
                    Key = "theme",
                    Group = "系统与守护",
                    Title = "界面外观主题",
                    Subtitle = "切换 DeskPilot 控制台的深色、液态玻璃与浅色风格",
                    Keywords = "主题 外观 深空 哑光 液态 深玻 浅蓝 极简 日间 夜间",
                    IconGeom = "M 8,2 A 6,6 0 1 0 14,8 A 4.5,4.5 0 0 1 8,2 Z",
                    AccentHex = "#3B82F6",
                    BadgeTextGetter = delegate
                    {
                        string m = UiTheme.NormalizeMode(GlassMode);
                        if (UiTheme.IsDay(m)) return "浅色";
                        if (UiTheme.IsTranslucentDark(m)) return "深玻";
                        return "深空";
                    }
                },
                new SettingsNavEntry
                {
                    Key = "autowatch",
                    Group = "系统与守护",
                    Title = "自动守护与 AI",
                    Subtitle = "新文件静默入区、散落归档冷静期与 AI 分区诊断接口",
                    Keywords = "自动守护 后台 冷静期 归档 ai deepseek ollama openai api key 诊断",
                    IconGeom = "M 8,1.5 L 13.5,3.8 L 13.5,7.8 C 13.5,11.2 11.2,13.4 8,14.6 C 4.8,13.4 2.5,11.2 2.5,7.8 L 2.5,3.8 Z",
                    AccentHex = "#10B981",
                    StatusGetter = delegate { return cfg.AutoWatch != null && cfg.AutoWatch.Enabled; }
                }
            };
        }

        // =========================================================================
        // SETTINGS WORKSPACE 2.0 — Two-Pane Categorized Sidebar + Focused Detail View
        // =========================================================================
        private UIElement BuildSettingsView()
        {
            if (_engine.Config.QuickHide == null) _engine.Config.QuickHide = new DesktopQuickHideConfig();
            if (_engine.Config.RadialMenu == null) _engine.Config.RadialMenu = new RadialMenuConfig();
            if (_engine.Config.Widgets == null) _engine.Config.Widgets = new DesktopWidgetsConfig();
            if (_engine.Config.Organizer == null) _engine.Config.Organizer = new DesktopOrganizerConfig();
            if (_engine.Config.TopSystemBar == null) _engine.Config.TopSystemBar = new TopSystemBarConfig();
            if (_engine.Config.DynamicIsland == null) _engine.Config.DynamicIsland = new DynamicIslandConfig();
            if (_engine.Config.ClipboardHistory == null) _engine.Config.ClipboardHistory = new ClipboardHistoryConfig();
            if (_engine.Config.QuickSearch == null) _engine.Config.QuickSearch = new QuickSearchConfig();

            string activeKey = NormalizeSettingsSection(_settingsSection);
            _settingsSection = activeKey;
            bool day = UiTheme.IsDay(GlassMode);

            var entries = GetSettingsNavEntries();
            string query = (_searchQuery ?? "").Trim();
            List<SettingsNavEntry> matchedEntries = entries;
            if (!string.IsNullOrEmpty(query))
            {
                matchedEntries = entries.Where(delegate(SettingsNavEntry e)
                {
                    return (e.Title != null && e.Title.IndexOf(query, StringComparison.OrdinalIgnoreCase) >= 0)
                        || (e.Subtitle != null && e.Subtitle.IndexOf(query, StringComparison.OrdinalIgnoreCase) >= 0)
                        || (e.Keywords != null && e.Keywords.IndexOf(query, StringComparison.OrdinalIgnoreCase) >= 0);
                }).ToList();
            }

            // Root 2-column layout: Left Sidebar (236px) + Gap (18px) + Right Focused Workspace (*)
            // Constrain overall workspace max width so sidebar & content stay tightly paired even on 2K/4K ultrawides
            var rootGrid = new Grid
            {
                MaxWidth = 1320,
                HorizontalAlignment = HorizontalAlignment.Stretch
            };
            rootGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(236) });
            rootGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(18) });
            rootGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            // --- LEFT SIDEBAR ---
            var sidebarShell = new Border
            {
                CornerRadius = new CornerRadius(16),
                Background = day ? UiTheme.BrushHex("#FFFFFF", 245) : UiTheme.BrushHex("#16181E", 238),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 12, 10, 12)
            };

            var navStack = new StackPanel();
            int enabledModules = entries.Count(delegate(SettingsNavEntry e) { return e.StatusGetter != null && e.StatusGetter() == true; });
            int toggleableModules = entries.Count(delegate(SettingsNavEntry e) { return e.StatusGetter != null; });

            var navHeader = new DockPanel { Margin = new Thickness(8, 0, 8, 10) };
            var countPill = new Border
            {
                CornerRadius = new CornerRadius(9),
                Background = day ? UiTheme.BrushHex("#E8F2FF") : UiTheme.BrushHex("#5B7BEA", 36),
                Padding = new Thickness(7, 2, 7, 2),
                VerticalAlignment = VerticalAlignment.Center,
                Child = new TextBlock
                {
                    Text = string.Format("{0}/{1} 开启", enabledModules, toggleableModules),
                    FontSize = 10.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgAccent(GlassMode)
                }
            };
            DockPanel.SetDock(countPill, Dock.Right);
            navHeader.Children.Add(countPill);
            navHeader.Children.Add(new TextBlock
            {
                Text = "功能设置目录",
                FontSize = 12.5,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center
            });
            navStack.Children.Add(navHeader);

            if (!string.IsNullOrEmpty(query))
            {
                var filterDock = new DockPanel();
                var clearFilterTxt = new TextBlock
                {
                    Text = "清除",
                    FontSize = 11,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgAccent(GlassMode),
                    Cursor = Cursors.Hand,
                    Margin = new Thickness(6, 0, 0, 0),
                    VerticalAlignment = VerticalAlignment.Center
                };
                clearFilterTxt.MouseLeftButtonDown += delegate(object s, MouseButtonEventArgs ev)
                {
                    ev.Handled = true;
                    ClearGlobalSearch(true);
                };
                DockPanel.SetDock(clearFilterTxt, Dock.Right);
                filterDock.Children.Add(clearFilterTxt);
                filterDock.Children.Add(new TextBlock
                {
                    Text = matchedEntries.Count > 0
                        ? string.Format("筛选「{0}」：{1} 项", query, matchedEntries.Count)
                        : string.Format("未找到「{0}」", query),
                    FontSize = 11,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    TextTrimming = TextTrimming.CharacterEllipsis,
                    VerticalAlignment = VerticalAlignment.Center
                });
                var filterNote = new Border
                {
                    CornerRadius = new CornerRadius(8),
                    Background = day ? UiTheme.BrushHex("#EFF6FF") : UiTheme.BrushHex("#38BDF8", 24),
                    Padding = new Thickness(8, 5, 8, 5),
                    Margin = new Thickness(4, 0, 4, 8),
                    Child = filterDock
                };
                navStack.Children.Add(filterNote);
            }

            // Never leave the left Settings directory blank on 0 search matches: keep showing the full catalog below the hint.
            List<SettingsNavEntry> displayEntries = matchedEntries.Count > 0 ? matchedEntries : entries;
            string lastGroup = null;
            foreach (SettingsNavEntry item in displayEntries)
            {
                if (item.Group != lastGroup)
                {
                    navStack.Children.Add(new TextBlock
                    {
                        Text = item.Group,
                        FontSize = 10.5,
                        FontWeight = FontWeights.SemiBold,
                        Foreground = UiTheme.FgMuted(GlassMode),
                        Margin = new Thickness(10, lastGroup == null ? 2 : 12, 8, 5)
                    });
                    lastGroup = item.Group;
                }
                navStack.Children.Add(BuildSettingsSidebarItem(item, string.Equals(item.Key, activeKey, StringComparison.OrdinalIgnoreCase)));
            }

            var sidebarScroll = new ScrollViewer
            {
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                Content = navStack
            };
            sidebarShell.Child = sidebarScroll;
            Grid.SetColumn(sidebarShell, 0);
            rootGrid.Children.Add(sidebarShell);

            // --- RIGHT FOCUSED DETAIL PANE ---
            UIElement detailContent;
            if (!string.IsNullOrEmpty(query) && matchedEntries.Count > 0 && !matchedEntries.Any(delegate(SettingsNavEntry e) { return e.Key == activeKey; }))
            {
                detailContent = BuildSettingsSearchResultsView(query, matchedEntries);
            }
            else if (activeKey == "global_skin") detailContent = BuildSettingsGlobalSkinSection();
            else if (activeKey == "taskbar") detailContent = BuildSettingsTaskbarSection();
            else if (activeKey == "dock") detailContent = BuildSettingsDockSection();
            else if (activeKey == "topbar") detailContent = BuildSettingsTopSystemBarSection();
            else if (activeKey == "island") detailContent = BuildSettingsIslandSection();
            else if (activeKey == "zones") detailContent = BuildSettingsZonesSection();
            else if (activeKey == "quickhide") detailContent = BuildSettingsQuickHideSection();
            else if (activeKey == "radial") detailContent = BuildSettingsRadialSection();
            else if (activeKey == "clipboard") detailContent = BuildSettingsClipboardSection();
            else if (activeKey == "quicksearch") detailContent = BuildSettingsQuickSearchSection();
            else if (activeKey == "widgets") detailContent = BuildSettingsWidgetsSection();
            else if (activeKey == "theme") detailContent = BuildSettingsThemeSection();
            else if (activeKey == "autowatch") detailContent = BuildSettingsAutoWatchSection();
            else detailContent = BuildSettingsGlobalSkinSection();

            // Keep detail pane cleanly left-aligned right next to sidebar (zero awkward void gap)
            var detailContainer = new Border
            {
                MaxWidth = 1040,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Padding = new Thickness(0, 0, 8, 24),
                Child = detailContent
            };

            var detailScroll = new ScrollViewer
            {
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                Content = detailContainer
            };
            Grid.SetColumn(detailScroll, 2);
            rootGrid.Children.Add(detailScroll);

            return rootGrid;
        }

        private UIElement BuildSettingsSidebarItem(SettingsNavEntry entry, bool active)
        {
            bool day = UiTheme.IsDay(GlassMode);
            Brush restBg = active
                ? (day ? UiTheme.BrushHex("#EBF4FF") : UiTheme.BrushHex("#5B7BEA", 40))
                : Brushes.Transparent;
            Brush hoverBg = active
                ? restBg
                : (day ? UiTheme.BrushHex("#F2F4F8") : UiTheme.BrushHex("#FFFFFF", 14));

            var row = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = restBg,
                BorderBrush = active
                    ? (day ? UiTheme.BrushHex("#0A84FF", 70) : UiTheme.BrushHex("#7C9BFF", 80))
                    : Brushes.Transparent,
                BorderThickness = new Thickness(1),
                Padding = new Thickness(8, 8, 10, 8),
                Margin = new Thickness(0, 1, 0, 2),
                Cursor = Cursors.Hand
            };

            var dock = new DockPanel();

            // Left active accent bar
            var indicator = new Border
            {
                Width = 3,
                Height = 16,
                CornerRadius = new CornerRadius(1.5),
                Background = active ? UiTheme.AccentSolid(GlassMode) : Brushes.Transparent,
                Margin = new Thickness(0, 0, 7, 0),
                VerticalAlignment = VerticalAlignment.Center
            };
            DockPanel.SetDock(indicator, Dock.Left);
            dock.Children.Add(indicator);

            // Vector icon badge
            var iconWrap = new Border
            {
                Width = 24,
                Height = 24,
                CornerRadius = new CornerRadius(7),
                Background = active
                    ? UiTheme.BrushHex(entry.AccentHex, day ? (byte)36 : (byte)54)
                    : (day ? UiTheme.BrushHex("#F1F5F9") : UiTheme.BrushHex("#FFFFFF", 12)),
                Margin = new Thickness(0, 0, 9, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Child = BuildSettingsVectorIcon(entry.IconGeom, 12.5,
                    active ? UiTheme.BrushHex(entry.AccentHex) : UiTheme.FgSecondary(GlassMode))
            };
            DockPanel.SetDock(iconWrap, Dock.Left);
            dock.Children.Add(iconWrap);

            // Right status dot or compact text badge
            if (entry.StatusGetter != null)
            {
                bool? on = entry.StatusGetter();
                if (on.HasValue)
                {
                    var dot = new Ellipse
                    {
                        Width = 7,
                        Height = 7,
                        Fill = on.Value
                            ? UiTheme.BrushHex("#22C55E")
                            : (day ? UiTheme.BrushHex("#CBD5E1") : UiTheme.BrushHex("#475569")),
                        VerticalAlignment = VerticalAlignment.Center,
                        Margin = new Thickness(6, 0, 0, 0),
                        ToolTip = on.Value ? "已启用" : "未启用"
                    };
                    DockPanel.SetDock(dot, Dock.Right);
                    dock.Children.Add(dot);
                }
            }
            else if (entry.BadgeTextGetter != null)
            {
                string badgeText = entry.BadgeTextGetter();
                if (!string.IsNullOrEmpty(badgeText))
                {
                    var badge = new Border
                    {
                        CornerRadius = new CornerRadius(6),
                        Background = day ? UiTheme.BrushHex("#EEF2F7") : UiTheme.BrushHex("#FFFFFF", 14),
                        Padding = new Thickness(6, 1.5, 6, 1.5),
                        VerticalAlignment = VerticalAlignment.Center,
                        Margin = new Thickness(4, 0, 0, 0),
                        Child = new TextBlock
                        {
                            Text = badgeText,
                            FontSize = 10,
                            FontWeight = FontWeights.SemiBold,
                            Foreground = UiTheme.FgSecondary(GlassMode)
                        }
                    };
                    DockPanel.SetDock(badge, Dock.Right);
                    dock.Children.Add(badge);
                }
            }

            dock.Children.Add(new TextBlock
            {
                Text = entry.Title,
                FontSize = 12.5,
                FontWeight = active ? FontWeights.SemiBold : FontWeights.Normal,
                Foreground = active ? UiTheme.FgPrimary(GlassMode) : UiTheme.FgSecondary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                TextTrimming = TextTrimming.CharacterEllipsis
            });

            row.Child = dock;
            row.MouseEnter += delegate { if (!active) row.Background = hoverBg; };
            row.MouseLeave += delegate { if (!active) row.Background = restBg; };
            string targetKey = entry.Key;
            row.MouseLeftButtonUp += delegate
            {
                if (_settingsSection != targetKey)
                {
                    _settingsSection = targetKey;
                    RenderActiveTab();
                }
            };
            return row;
        }

        private UIElement BuildSettingsSearchResultsView(string query, List<SettingsNavEntry> matches)
        {
            var sp = new StackPanel();
            sp.Children.Add(new TextBlock
            {
                Text = string.Format("搜索「{0}」匹配的功能模块（{1} 项）", query, matches.Count),
                FontSize = 16,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                Margin = new Thickness(2, 4, 0, 12)
            });

            foreach (SettingsNavEntry entry in matches)
            {
                SettingsNavEntry cap = entry;
                var card = new Border
                {
                    CornerRadius = new CornerRadius(14),
                    Background = UiTheme.CardBg(GlassMode),
                    BorderBrush = UiTheme.DividerBrush(GlassMode),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(16, 12, 16, 12),
                    Margin = new Thickness(0, 0, 0, 10),
                    Cursor = Cursors.Hand
                };
                var dp = new DockPanel();
                var go = new TextBlock
                {
                    Text = "进入设置 →",
                    FontSize = 12,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgAccent(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center
                };
                DockPanel.SetDock(go, Dock.Right);
                dp.Children.Add(go);

                var info = new StackPanel();
                info.Children.Add(new TextBlock
                {
                    Text = cap.Title,
                    FontSize = 14,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgPrimary(GlassMode)
                });
                info.Children.Add(new TextBlock
                {
                    Text = cap.Subtitle,
                    FontSize = 11.5,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    Margin = new Thickness(0, 3, 0, 0)
                });
                dp.Children.Add(info);
                card.Child = dp;
                card.MouseLeftButtonUp += delegate
                {
                    _settingsSection = cap.Key;
                    RenderActiveTab();
                };
                sp.Children.Add(card);
            }
            return sp;
        }
    }
}