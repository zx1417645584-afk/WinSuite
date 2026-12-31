using System;
using System.Windows;
using System.Windows.Controls;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private void ScheduleHostHotkeyStatusRefresh()
        {
            if (!Program.IsConsoleHostMode && !ConsoleHostIpc.IsConnected) return;
            Program.InvalidateHostHotkeyStatusCache();
            int tabSnap = _activeTab;
            string secSnap = _settingsSection;
            System.Threading.Tasks.Task.Run(async delegate
            {
                await System.Threading.Tasks.Task.Delay(150).ConfigureAwait(false);
                Program.GetHostHotkeyStatusCached(true);
                if (_isClosed) return;
                _ = Dispatcher.BeginInvoke(new Action(delegate
                {
                    if (!_isClosed && _activeTab == tabSnap && _settingsSection == secSnap)
                        RenderActiveTab();
                }));
            });
        }

        private UIElement BuildSettingsClipboardSection()
        {
            if (_engine.Config.ClipboardHistory == null) _engine.Config.ClipboardHistory = new ClipboardHistoryConfig();
            var cb = _engine.Config.ClipboardHistory;
            var root = new StackPanel();

            var openBtn = MakeActionBtn("立即呼出剪贴板", "#0284C7", "#FFFFFF", delegate { Program.TriggerClipboardViaHostOrLocal(); });
            openBtn.Margin = new Thickness(0, 0, 6, 0);

            root.Children.Add(BuildSettingsHero(
                "桌面空间与交互",
                "液态玻璃剪贴板历史",
                "基于 OS 原生剪贴板事件监听（0% 轮询 CPU），支持文本 / 图片 / 文件历史、置顶、一键回贴与敏感凭据自动过滤",
                "M 5,2 L 11,2 L 11,4 L 13,4 L 13,14 L 3,14 L 3,4 L 5,4 Z M 6,1.5 L 10,1.5 L 10,3.5 L 6,3.5 Z",
                "#0EA5E9",
                cb.Enabled,
                delegate(bool on)
                {
                    cb.Enabled = on;
                    if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected) _engine.SaveConfig();
                    else _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    ScheduleHostHotkeyStatusRefresh();
                    RenderActiveTab();
                    SetStatus(on ? ("已启用剪贴板历史（快捷键 " + (cb.Hotkey ?? "Alt+V") + "）") : "已关闭剪贴板历史监听");
                },
                new UIElement[] { openBtn }));

            // Hotkey & status card
            StackPanel hkBody;
            root.Children.Add(BuildSettingsSectionCard("呼出快捷键与回贴", "按下全局快捷键瞬间呼出历史浮层，选中条目自动回贴到原窗口", out hkBody));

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
            string[] choices = new[] { "Alt+V", "Ctrl+Shift+V", "Alt+C", "F4", "Ctrl+Alt+V" };
            int selIdx = 0;
            for (int i = 0; i < choices.Length; i++)
            {
                hkBox.Items.Add(choices[i]);
                if (string.Equals(cb.Hotkey ?? "Alt+V", choices[i], StringComparison.OrdinalIgnoreCase)) selIdx = i;
            }
            hkBox.SelectedIndex = selIdx;
            hkBox.SelectionChanged += delegate
            {
                if (hkBox.SelectedItem == null) return;
                cb.Hotkey = hkBox.SelectedItem.ToString();
                if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected) _engine.SaveConfig();
                else _engine.SaveConfigAsync();
                TriggerBeautyAndWidgetSync();
                ScheduleHostHotkeyStatusRefresh();
                RenderActiveTab();
            };
            hkRow.Children.Add(hkBox);
            hkBody.Children.Add(hkRow);

            hkBody.Children.Add(new Border
            {
                CornerRadius = new CornerRadius(8),
                Background = UiTheme.InnerCardBg(GlassMode),
                Padding = new Thickness(10, 7, 10, 7),
                Margin = new Thickness(0, 0, 0, 8),
                Child = new TextBlock
                {
                    Text = !cb.Enabled
                        ? "当前未开启：打开上方主开关即可无感监听剪贴板变更"
                        : (Program.IsClipboardHotkeyRegistered
                            ? ("已注册生效：随时按下 " + (cb.Hotkey ?? "Alt+V") + " 呼出剪贴板历史")
                            : ("提示：" + (string.IsNullOrEmpty(Program.ClipboardHotkeyError) ? "当前热键被其他软件占用，请切换" : Program.ClipboardHotkeyError))),
                    FontSize = 11.5,
                    Foreground = (cb.Enabled && Program.IsClipboardHotkeyRegistered) ? UiTheme.FgSuccess(GlassMode) : UiTheme.FgSecondary(GlassMode)
                }
            });

            AddSettingToggleRow(
                hkBody,
                "选中条目自动回贴到原窗口",
                "点击或回车选中历史记录后，自动切回原窗口并发送 Ctrl+V",
                cb.PasteBackAutomatically,
                delegate(bool on) { cb.PasteBackAutomatically = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                false,
                !cb.Enabled);

            // Privacy & LRU Budget card
            StackPanel privBody;
            root.Children.Add(BuildSettingsSectionCard("隐私保护与内存预算", "默认跳过密码/API Key/Token，持久化采用 Windows DPAPI 加密，图片严格 LRU 封顶", out privBody));

            AddSettingToggleRow(
                privBody,
                "自动过滤密码、API Key 与敏感凭据",
                "自动识别密码管理器的屏蔽标记以及 sk-/ghp_/JWT/私钥等敏感字符串并跳过收录",
                cb.FilterSensitive,
                delegate(bool on) { cb.FilterSensitive = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                true,
                !cb.Enabled);

            AddSettingToggleRow(
                privBody,
                "加密持久化文本与文件记录",
                "通过 Windows DPAPI（CurrentUser）加密保存文本与路径历史，重启不丢失",
                cb.PersistHistory,
                delegate(bool on) { cb.PersistHistory = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                true,
                !cb.Enabled);

            AddCompactSlider(
                privBody,
                "最大历史条数",
                20, 200, 10, Math.Max(20, Math.Min(200, cb.MaxItems)),
                delegate(double v) { return ((int)Math.Round(v)) + " 条"; },
                delegate(double v) { cb.MaxItems = (int)Math.Round(v); },
                delegate { _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                !cb.Enabled);

            AddCompactSlider(
                privBody,
                "图片内存 LRU 上限",
                4, 48, 4, Math.Max(4, Math.Min(48, cb.MaxImageMemoryMb)),
                delegate(double v) { return ((int)Math.Round(v)) + " MB"; },
                delegate(double v) { cb.MaxImageMemoryMb = (int)Math.Round(v); },
                delegate { _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                !cb.Enabled);

            var actionRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 8, 0, 0) };
            actionRow.Children.Add(MakeActionBtn("清空未置顶历史", "#1E293B", "#E2E8F0", delegate
            {
                Program.ClearClipboardViaHostOrLocal(false);
                SetStatus("已清空未置顶剪贴板历史");
            }));
            var clearAllBtn = MakeActionBtn("彻底清空全部记录", "#7F1D1D", "#FEE2E2", delegate
            {
                Program.ClearClipboardViaHostOrLocal(true);
                SetStatus("已彻底清空全部剪贴板历史");
            });
            clearAllBtn.Margin = new Thickness(8, 0, 0, 0);
            actionRow.Children.Add(clearAllBtn);
            privBody.Children.Add(actionRow);

            // Optical Skin card
            StackPanel cbSkinBody;
            root.Children.Add(BuildSettingsSectionCard("浮层光学皮肤", "独立定制剪贴板历史浮层的玻璃质感（切换全局皮肤时自动联动）", out cbSkinBody));
            string curCbSkin = LiquidGlassChrome.NormalizeSkin(cb.MaterialStyle);
            var cbSkins = new[]
            {
                Tuple.Create("liquid", "真·液态玻璃", "#3B82F6", "#A5B4FC"),
                Tuple.Create("aurora", "极光冰晶", "#06B6D4", "#8B5CF6"),
                Tuple.Create("obsidian", "深空黑曜", "#181B24", "#2F3545"),
                Tuple.Create("crystal", "纯透水晶", "#CBD5E1", "#E2E8F0")
            };
            cbSkinBody.Children.Add(BuildSkinChoiceCards(cbSkins, curCbSkin, delegate(string id)
            {
                cb.MaterialStyle = id;
                if (!Program.IsConsoleHostMode && !ConsoleHostIpc.IsConnected) _engine.SaveConfigAsync();
                TriggerBeautyAndWidgetSync();
                RenderActiveTab();
                SetStatus("剪贴板历史皮肤已切换为：" + DescribeMaterialName(id));
            }));

            return root;
        }

        private UIElement BuildSettingsQuickSearchSection()
        {
            if (_engine.Config.QuickSearch == null) _engine.Config.QuickSearch = new QuickSearchConfig();
            var qs = _engine.Config.QuickSearch;
            var root = new StackPanel();

            var testBtn = MakeActionBtn("立即呼出秒搜", "#0284C7", "#FFFFFF", delegate { Program.TriggerQuickSearchViaHostOrLocal(); });
            testBtn.Margin = new Thickness(0, 0, 6, 0);

            root.Children.Add(BuildSettingsHero(
                "桌面空间与交互",
                "全局秒搜 (Everything)",
                "原生 Win32 WM_COPYDATA 联动 Everything 实现全盘毫秒检索；未运行 Everything 时自动平滑降级为本地极速索引",
                "M 6.5,2 A 4.5,4.5 0 1 0 6.5,11 A 4.5,4.5 0 1 0 6.5,2 Z M 10,10 L 14,14",
                "#10B981",
                qs.Enabled,
                delegate(bool on)
                {
                    qs.Enabled = on;
                    if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected) _engine.SaveConfig();
                    else _engine.SaveConfigAsync();
                    TriggerBeautyAndWidgetSync();
                    ScheduleHostHotkeyStatusRefresh();
                    RenderActiveTab();
                    SetStatus(on ? ("已启用全局秒搜（快捷键 " + (qs.Hotkey ?? "Alt+D") + "）") : "已关闭全局秒搜");
                },
                new UIElement[] { testBtn }));

            // Everything IPC Status + Hotkey Card
            StackPanel evBody;
            root.Children.Add(BuildSettingsSectionCard("Everything IPC 连接与快捷键", "零第三方 DLL、零常驻索引线程，关闭浮层即 0 内存/CPU 占用", out evBody));

            bool evRunning = EverythingIpcClient.IsEverythingRunning();
            evBody.Children.Add(new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = UiTheme.InnerCardBg(GlassMode),
                Padding = new Thickness(12, 9, 12, 9),
                Margin = new Thickness(0, 0, 0, 10),
                Child = new TextBlock
                {
                    Text = evRunning
                        ? "⚡ 已检测到 Everything 正在运行（支持全盘文件与文件夹毫秒级 IPC 检索）"
                        : "📂 未检测到运行中的 Everything：当前会自动降级检索桌面、开始菜单、文档与下载目录",
                    FontSize = 11.8,
                    Foreground = evRunning ? UiTheme.FgSuccess(GlassMode) : UiTheme.FgSecondary(GlassMode),
                    TextWrapping = TextWrapping.Wrap
                }
            });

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
            string[] choices = new[] { "Alt+D", "Alt+F", "Ctrl+Space", "Ctrl+Shift+F", "Alt+S" };
            int selIdx = 0;
            for (int i = 0; i < choices.Length; i++)
            {
                hkBox.Items.Add(choices[i]);
                if (string.Equals(qs.Hotkey ?? "Alt+D", choices[i], StringComparison.OrdinalIgnoreCase)) selIdx = i;
            }
            hkBox.SelectedIndex = selIdx;
            hkBox.SelectionChanged += delegate
            {
                if (hkBox.SelectedItem == null) return;
                qs.Hotkey = hkBox.SelectedItem.ToString();
                if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected) _engine.SaveConfig();
                else _engine.SaveConfigAsync();
                TriggerBeautyAndWidgetSync();
                ScheduleHostHotkeyStatusRefresh();
                RenderActiveTab();
            };
            hkRow.Children.Add(hkBox);
            evBody.Children.Add(hkRow);

            evBody.Children.Add(new Border
            {
                CornerRadius = new CornerRadius(8),
                Background = UiTheme.InnerCardBg(GlassMode),
                Padding = new Thickness(10, 7, 10, 7),
                Margin = new Thickness(0, 0, 0, 8),
                Child = new TextBlock
                {
                    Text = !qs.Enabled
                        ? "当前未开启：打开上方主开关即可全局生效"
                        : (Program.IsQuickSearchHotkeyRegistered
                            ? ("已注册生效：随时按下 " + (qs.Hotkey ?? "Alt+D") + " 呼出全局秒搜")
                            : ("提示：" + (string.IsNullOrEmpty(Program.QuickSearchHotkeyError) ? "当前热键被其他软件占用，请切换" : Program.QuickSearchHotkeyError))),
                    FontSize = 11.5,
                    Foreground = (qs.Enabled && Program.IsQuickSearchHotkeyRegistered) ? UiTheme.FgSuccess(GlassMode) : UiTheme.FgSecondary(GlassMode)
                }
            });

            AddSettingToggleRow(
                evBody,
                "优先通过 Win32 IPC 联动 Everything",
                "检测到 Everything 运行时走 WM_COPYDATA 毫秒级全盘检索",
                qs.UseEverythingIpc,
                delegate(bool on) { qs.UseEverythingIpc = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                true,
                !qs.Enabled);

            AddSettingToggleRow(
                evBody,
                "未安装 Everything 时自动降级本地极速索引",
                "自动检索桌面、开始菜单、文档与下载目录（不驻留后台索引线程）",
                qs.FallbackLocalSearch,
                delegate(bool on) { qs.FallbackLocalSearch = on; _engine.SaveConfigAsync(); TriggerBeautyAndWidgetSync(); },
                false,
                !qs.Enabled);

            // Optical Skin card
            StackPanel qsSkinBody;
            root.Children.Add(BuildSettingsSectionCard("浮层光学皮肤", "独立定制全局秒搜浮层的玻璃质感（切换全局皮肤时自动联动）", out qsSkinBody));
            string curQsSkin = LiquidGlassChrome.NormalizeSkin(qs.MaterialStyle);
            var qsSkins = new[]
            {
                Tuple.Create("liquid", "真·液态玻璃", "#3B82F6", "#A5B4FC"),
                Tuple.Create("aurora", "极光冰晶", "#06B6D4", "#8B5CF6"),
                Tuple.Create("obsidian", "深空黑曜", "#181B24", "#2F3545"),
                Tuple.Create("crystal", "纯透水晶", "#CBD5E1", "#E2E8F0")
            };
            qsSkinBody.Children.Add(BuildSkinChoiceCards(qsSkins, curQsSkin, delegate(string id)
            {
                qs.MaterialStyle = id;
                if (!Program.IsConsoleHostMode && !ConsoleHostIpc.IsConnected) _engine.SaveConfigAsync();
                TriggerBeautyAndWidgetSync();
                RenderActiveTab();
                SetStatus("全局秒搜皮肤已切换为：" + DescribeMaterialName(id));
            }));

            return root;
        }
    }
}
