using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Threading;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Threading;
using Microsoft.Win32;

namespace DeskPilot
{
    public partial class MainWindow
    {
        private string _studioSelectedId;
        private string _studioDraftManifestJson;
        private string _studioDraftLogicJs;
        private string _studioLastPrompt = "";
        private bool _studioGenerating;
        private CancellationTokenSource _studioGenCts;

        private void NotifyCustomWidgetsChanged()
        {
            if (Program.IsConsoleHostMode || ConsoleHostIpc.IsConnected)
            {
                ConsoleHostIpc.SendToResidentAsync(new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.ConfigChanged,
                    Action = "custom_widgets"
                }, 200);
                ConsoleHostIpc.SendToResidentAsync(new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.SyncBeauty,
                    Action = "custom_widgets"
                }, 200);
                if (_onRefreshTray != null) _onRefreshTray();
                return;
            }
            TriggerBeautyAndWidgetSync();
        }

        internal void OpenAiToolGenerator(string selectWidgetId = null)
        {
            if (!string.IsNullOrWhiteSpace(selectWidgetId))
            {
                _studioSelectedId = selectWidgetId;
                var pkg = CustomWidgetStudioService.LoadAllPackages(_engine.DataDir)
                    .FirstOrDefault(p => p.Manifest != null && string.Equals(p.Manifest.Id, selectWidgetId, StringComparison.OrdinalIgnoreCase));
                if (pkg != null)
                {
                    _studioDraftManifestJson = pkg.ManifestJson;
                    _studioDraftLogicJs = pkg.LogicJs;
                }
            }
            NavigateToTabAsync(10);
        }

        private UIElement BuildWidgetStudioView(bool showBackHeader = false)
        {
            var packages = CustomWidgetStudioService.LoadAllPackages(_engine.DataDir);
            CustomWidgetPackage activePkg = !string.IsNullOrWhiteSpace(_studioSelectedId)
                ? packages.FirstOrDefault(p => p.Manifest != null && string.Equals(p.Manifest.Id, _studioSelectedId, StringComparison.OrdinalIgnoreCase))
                : packages.FirstOrDefault();

            if (activePkg != null && string.IsNullOrWhiteSpace(_studioDraftManifestJson))
            {
                _studioSelectedId = activePkg.Manifest.Id;
                _studioDraftManifestJson = activePkg.ManifestJson;
                _studioDraftLogicJs = activePkg.LogicJs;
            }

            bool day = UiTheme.IsDay(GlassMode);
            var aiSnap = _engine.GetAiConfigSnapshot();
            bool hasAiKey = !string.IsNullOrWhiteSpace(aiSnap.ApiKey)
                || ((aiSnap.BaseUrl ?? "").IndexOf("localhost", StringComparison.OrdinalIgnoreCase) >= 0)
                || ((aiSnap.BaseUrl ?? "").IndexOf("127.0.0.1", StringComparison.OrdinalIgnoreCase) >= 0);

            var outer = new StackPanel { Margin = new Thickness(0, 0, 4, 24) };

            // 1. Top One-Sentence AI Tool Prompt Card
            var aiCard = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(16, 14, 16, 14),
                Margin = new Thickness(0, 0, 0, 12)
            };
            var aiStack = new StackPanel();
            var aiTopDock = new DockPanel { Margin = new Thickness(0, 0, 0, 8) };
            bool qjsOk = NativeCoreInterop.IsQuickJsAvailable();
            var qjsPill = new Border
            {
                CornerRadius = new CornerRadius(8),
                Background = qjsOk ? UiTheme.BrushHex("#10B981", 38) : UiTheme.BrushHex("#EF4444", 38),
                Padding = new Thickness(8, 2.5, 8, 2.5),
                VerticalAlignment = VerticalAlignment.Center,
                Child = new TextBlock
                {
                    Text = qjsOk ? "⚡ QuickJS 隔离沙箱就绪（保存后自动同步到「桌面美化 → 桌面组件」）" : "QuickJS 原生模块未加载",
                    FontSize = 10.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = qjsOk ? UiTheme.FgSuccess(GlassMode) : UiTheme.BrushHex("#EF4444")
                }
            };
            DockPanel.SetDock(qjsPill, Dock.Right);
            aiTopDock.Children.Add(qjsPill);
            aiTopDock.Children.Add(new TextBlock
            {
                Text = "✨ 一句话出工具（液态玻璃桌面小工具）",
                FontSize = 14.5,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center
            });
            aiStack.Children.Add(aiTopDock);

            // Prompt input with clean placeholder overlay
            var promptGrid = new Grid { Margin = new Thickness(0, 0, 0, 9) };
            var promptBox = new TextBox
            {
                Text = _studioLastPrompt ?? "",
                FontSize = 13,
                Height = 56,
                TextWrapping = TextWrapping.Wrap,
                AcceptsReturn = true,
                Padding = new Thickness(10, 8, 10, 8),
                Background = UiTheme.InputBg(GlassMode),
                Foreground = UiTheme.FgPrimary(GlassMode),
                CaretBrush = UiTheme.FgPrimary(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1)
            };
            var promptPlaceholder = new TextBlock
            {
                Text = "输入一句话需求，例如：「做一个今日喝水计数器和下班倒计时卡片」或「做一个一键随机选午饭小工具」（Ctrl+Enter 生成）",
                FontSize = 12,
                Foreground = UiTheme.FgMuted(GlassMode),
                Margin = new Thickness(12, 9, 12, 0),
                TextWrapping = TextWrapping.Wrap,
                IsHitTestVisible = false,
                Visibility = string.IsNullOrEmpty(promptBox.Text) ? Visibility.Visible : Visibility.Collapsed
            };
            promptBox.TextChanged += delegate
            {
                _studioLastPrompt = promptBox.Text;
                promptPlaceholder.Visibility = string.IsNullOrEmpty(promptBox.Text) ? Visibility.Visible : Visibility.Collapsed;
            };
            promptGrid.Children.Add(promptBox);
            promptGrid.Children.Add(promptPlaceholder);
            aiStack.Children.Add(promptGrid);

            var aiBtnRow = new WrapPanel { Margin = new Thickness(0, 0, 0, 2) };
            var genBtn = MakeActionBtn("✨ 一键 AI 生成", "#7C3AED", "#FFFFFF", null);
            var cancelBtn = MakeActionBtn("✕ 取消", "#475569", "#FFFFFF", delegate
            {
                if (_studioGenCts != null)
                {
                    try { _studioGenCts.Cancel(); }
                    catch (Exception diagEx) { DiagLog.Swallow("MainWindow.WidgetStudio.CancelGen", diagEx); }
                }
            });
            cancelBtn.Margin = new Thickness(6, 0, 0, 0);
            cancelBtn.Visibility = Visibility.Collapsed;

            var keyBtn = MakeActionBtn(
                hasAiKey ? "⚙ DeepSeek 配置" : "⚙ 配置 API Key",
                hasAiKey ? "#1E293B" : "#D97706",
                "#FFFFFF",
                ShowTranslateSettingsDialog);
            keyBtn.Margin = new Thickness(8, 0, 0, 0);

            var copyPromptBtn = MakeActionBtn("📋 复制 Prompt 给网页 AI", "#1E293B", "#E2E8F0", delegate
            {
                try
                {
                    string q = string.IsNullOrWhiteSpace(promptBox.Text) ? "做一个简约实用的桌面小工具" : promptBox.Text.Trim();
                    Clipboard.SetText(CustomWidgetProtocol.BuildWebAiUserPrompt(q), TextDataFormat.UnicodeText);
                    SetStatus("已复制协议 Prompt 到剪贴板，可粘贴到任意网页 AI 生成后再点击「剪贴板导入」");
                }
                catch (Exception ex) { SetStatus("复制失败：" + ex.Message); }
            });
            copyPromptBtn.Margin = new Thickness(8, 0, 0, 0);

            var pasteImportBtn = MakeActionBtn("📥 剪贴板导入", "#0284C7", "#FFFFFF", delegate
            {
                ImportFromClipboardText();
            });
            pasteImportBtn.Margin = new Thickness(8, 0, 0, 0);

            var importZipBtn = MakeActionBtn("📦 导入 .dpwidget", "#0F766E", "#FFFFFF", delegate
            {
                ImportFromDpwidgetFile();
            });
            importZipBtn.Margin = new Thickness(8, 0, 0, 0);

            aiBtnRow.Children.Add(genBtn);
            aiBtnRow.Children.Add(cancelBtn);
            aiBtnRow.Children.Add(keyBtn);
            aiBtnRow.Children.Add(copyPromptBtn);
            aiBtnRow.Children.Add(pasteImportBtn);
            aiBtnRow.Children.Add(importZipBtn);
            aiStack.Children.Add(aiBtnRow);

            // Live generation progress / result banner directly under the button row!
            var genBanner = new Border
            {
                CornerRadius = new CornerRadius(10),
                Padding = new Thickness(12, 8, 12, 8),
                Margin = new Thickness(0, 10, 0, 0),
                BorderThickness = new Thickness(1),
                Visibility = Visibility.Collapsed
            };
            var genBannerText = new TextBlock
            {
                FontSize = 12,
                TextWrapping = TextWrapping.Wrap,
                FontWeight = FontWeights.Medium
            };
            genBanner.Child = genBannerText;
            aiStack.Children.Add(genBanner);

            Action<string, string> showGenBanner = delegate(string kind, string text)
            {
                genBanner.Visibility = Visibility.Visible;
                genBannerText.Text = text;
                if (kind == "busy")
                {
                    genBanner.Background = day ? UiTheme.BrushHex("#EEF2FF") : UiTheme.BrushHex("#4C1D95", 72);
                    genBanner.BorderBrush = day ? UiTheme.BrushHex("#818CF8") : UiTheme.BrushHex("#A78BFA", 140);
                    genBannerText.Foreground = day ? UiTheme.BrushHex("#3730A3") : UiTheme.BrushHex("#E9D5FF");
                }
                else if (kind == "ok")
                {
                    genBanner.Background = day ? UiTheme.BrushHex("#ECFDF5") : UiTheme.BrushHex("#064E3B", 85);
                    genBanner.BorderBrush = day ? UiTheme.BrushHex("#34D399") : UiTheme.BrushHex("#10B981", 150);
                    genBannerText.Foreground = day ? UiTheme.BrushHex("#065F46") : UiTheme.BrushHex("#A7F3D0");
                }
                else
                {
                    genBanner.Background = day ? UiTheme.BrushHex("#FEF2F2") : UiTheme.BrushHex("#7F1D1D", 85);
                    genBanner.BorderBrush = day ? UiTheme.BrushHex("#FCA5A5") : UiTheme.BrushHex("#F87171", 150);
                    genBannerText.Foreground = day ? UiTheme.BrushHex("#991B1B") : UiTheme.BrushHex("#FECACA");
                }
            };

            aiCard.Child = aiStack;
            outer.Children.Add(aiCard);

            // 2. Two-Column Main Workspace: Left = User's Saved AI Tools, Right = Live Liquid Glass Preview + Save/Sync + Collapsible Code
            var mainGrid = new Grid { Margin = new Thickness(0, 0, 0, 12) };
            mainGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(286) });
            mainGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(14) });
            mainGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            // Left: My Saved AI Tools (Zero forced preset templates!)
            var leftCard = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(12, 12, 12, 12)
            };
            var leftStack = new StackPanel();
            var leftTitleDock = new DockPanel { Margin = new Thickness(2, 0, 0, 8) };
            var goBeautyWidgetsLink = new TextBlock
            {
                Text = "去桌面组件 →",
                FontSize = 11,
                Foreground = UiTheme.FgAccent(GlassMode),
                VerticalAlignment = VerticalAlignment.Center,
                Cursor = Cursors.Hand,
                ToolTip = "打开「桌面美化 → 桌面组件」查看已同步的组件"
            };
            goBeautyWidgetsLink.MouseLeftButtonUp += delegate
            {
                _beautySubPage = "widgets";
                NavigateToTabAsync(4);
            };
            DockPanel.SetDock(goBeautyWidgetsLink, Dock.Right);
            leftTitleDock.Children.Add(goBeautyWidgetsLink);
            leftTitleDock.Children.Add(new TextBlock
            {
                Text = string.Format("我的 AI 工具（{0} 款）", packages.Count),
                FontSize = 13,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center
            });
            leftStack.Children.Add(leftTitleDock);

            if (packages.Count == 0)
            {
                leftStack.Children.Add(new Border
                {
                    CornerRadius = new CornerRadius(10),
                    Background = UiTheme.InnerCardBg(GlassMode),
                    BorderBrush = UiTheme.DividerBrush(GlassMode),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(12, 16, 12, 16),
                    Child = new TextBlock
                    {
                        Text = "暂无已保存的工具。\n\n在上方输入一句话需求，点击「一键 AI 生成」，保存后会自动同步到「桌面美化 → 桌面组件」。",
                        FontSize = 11.5,
                        Foreground = UiTheme.FgSecondary(GlassMode),
                        TextWrapping = TextWrapping.Wrap,
                        LineHeight = 19
                    }
                });
            }
            else
            {
                foreach (var pkg in packages)
                {
                    CustomWidgetPackage cap = pkg;
                    bool sel = activePkg != null && cap.Manifest != null && string.Equals(cap.Manifest.Id, activePkg.Manifest.Id, StringComparison.OrdinalIgnoreCase);
                    bool isOn = cap.Meta != null && cap.Meta.Enabled;
                    var itemCard = new Border
                    {
                        CornerRadius = new CornerRadius(10),
                        Background = sel
                            ? (day ? UiTheme.BrushHex("#EFF6FF") : UiTheme.BrushHex("#7C3AED", 40))
                            : UiTheme.InnerCardBg(GlassMode),
                        BorderBrush = sel ? UiTheme.AccentSolid(GlassMode) : UiTheme.DividerBrush(GlassMode),
                        BorderThickness = new Thickness(1),
                        Padding = new Thickness(10, 8, 10, 8),
                        Margin = new Thickness(0, 0, 0, 7),
                        Cursor = Cursors.Hand
                    };
                    var itemDock = new DockPanel();
                    var sw = MakeLumeSwitch(isOn, delegate(bool next)
                    {
                        if (cap.Meta == null) cap.Meta = new CustomWidgetUserMeta();
                        cap.Meta.Enabled = next;
                        CustomWidgetStudioService.SaveMetaOnly(_engine.DataDir, cap);
                        NotifyCustomWidgetsChanged();
                        SetStatus(next ? ("已贴到桌面：" + cap.Manifest.Name) : ("已从桌面收起：" + cap.Manifest.Name));
                    });
                    DockPanel.SetDock(sw, Dock.Right);
                    itemDock.Children.Add(sw);

                    var info = new StackPanel { Margin = new Thickness(0, 0, 8, 0) };
                    info.Children.Add(new TextBlock
                    {
                        Text = "✨ " + (cap.Manifest != null ? cap.Manifest.Name : ""),
                        FontSize = 12.2,
                        FontWeight = FontWeights.SemiBold,
                        Foreground = UiTheme.FgPrimary(GlassMode),
                        TextTrimming = TextTrimming.CharacterEllipsis
                    });
                    info.Children.Add(new TextBlock
                    {
                        Text = cap.Manifest != null ? (cap.Manifest.Description ?? cap.Manifest.Id) : "",
                        FontSize = 10.5,
                        Foreground = UiTheme.FgSecondary(GlassMode),
                        TextTrimming = TextTrimming.CharacterEllipsis,
                        Margin = new Thickness(0, 2, 0, 0)
                    });
                    itemDock.Children.Add(info);
                    itemCard.Child = itemDock;
                    itemCard.MouseLeftButtonUp += delegate(object s, MouseButtonEventArgs ev)
                    {
                        if (ev.Handled) return;
                        _studioSelectedId = cap.Manifest.Id;
                        _studioDraftManifestJson = cap.ManifestJson;
                        _studioDraftLogicJs = cap.LogicJs;
                        RenderActiveTab();
                    };
                    leftStack.Children.Add(itemCard);
                }
            }
            leftCard.Child = leftStack;
            Grid.SetColumn(leftCard, 0);
            mainGrid.Children.Add(leftCard);

            // Right: Live Preview + Permissions + Save/Sync + Collapsible Code Editor
            var rightCard = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 12, 14, 14)
            };
            var rightStack = new StackPanel();

            var previewHeader = new DockPanel { Margin = new Thickness(0, 0, 0, 8) };
            var previewActions = new StackPanel { Orientation = Orientation.Horizontal };
            var savePinBtn = MakeActionBtn("📌 保存并贴桌面", "#0284C7", "#FFFFFF", null);
            var saveOnlyBtn = MakeActionBtn("💾 保存到桌面组件", "#1E293B", "#E2E8F0", null);
            saveOnlyBtn.Margin = new Thickness(6, 0, 0, 0);
            var exportBtn = MakeActionBtn("⬇ 导出", "#1E293B", "#E2E8F0", null);
            exportBtn.Margin = new Thickness(6, 0, 0, 0);
            previewActions.Children.Add(savePinBtn);
            previewActions.Children.Add(saveOnlyBtn);
            previewActions.Children.Add(exportBtn);
            if (activePkg != null)
            {
                var delBtn = MakeActionBtn("🗑 删除", "#7F1D1D", "#FEE2E2", delegate
                {
                    string removedName = activePkg.Manifest != null ? activePkg.Manifest.Name : "";
                    CustomWidgetStudioService.DeleteCustomPackage(_engine.DataDir, activePkg.Manifest.Id);
                    _studioDraftManifestJson = null;
                    _studioDraftLogicJs = null;
                    _studioSelectedId = null;
                    NotifyCustomWidgetsChanged();
                    RenderActiveTab();
                    SetStatus("已删除工具并从「桌面组件」同步移除：" + removedName);
                });
                delBtn.Margin = new Thickness(6, 0, 0, 0);
                previewActions.Children.Add(delBtn);
            }
            DockPanel.SetDock(previewActions, Dock.Right);
            previewHeader.Children.Add(previewActions);
            previewHeader.Children.Add(new TextBlock
            {
                Text = "实时液态玻璃预览",
                FontSize = 13,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center
            });
            rightStack.Children.Add(previewHeader);

            // Live Glass Preview Stage (Tag="KeepOverWallpaper" keeps white glass text crisp in day mode)
            var previewStage = new Border
            {
                Tag = "KeepOverWallpaper",
                CornerRadius = new CornerRadius(14),
                Background = new LinearGradientBrush(Color.FromRgb(18, 28, 52), Color.FromRgb(32, 22, 58), 45),
                Padding = new Thickness(18, 18, 18, 18),
                Margin = new Thickness(0, 0, 0, 10),
                MinHeight = 176
            };
            var previewCenter = new Border { HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center };
            previewStage.Child = previewCenter;
            rightStack.Children.Add(previewStage);

            var validateText = new TextBlock
            {
                FontSize = 11.5,
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(2, 0, 0, 8)
            };
            rightStack.Children.Add(validateText);

            // Permission Gate Row
            var permPanel = new WrapPanel { Margin = new Thickness(0, 0, 0, 10) };
            bool curStats = activePkg != null && activePkg.Meta != null && activePkg.Meta.GrantSystemStats;
            bool curClip = activePkg != null && activePkg.Meta != null && activePkg.Meta.GrantClipboardRead;
            bool curNet = activePkg != null && activePkg.Meta != null && activePkg.Meta.GrantNetwork;
            var chkStats = new CheckBox { Content = "授权只读系统状态 (CPU/GPU/内存)", IsChecked = curStats, Foreground = UiTheme.FgSecondary(GlassMode), Margin = new Thickness(0, 0, 14, 4) };
            var chkClip = new CheckBox { Content = "授权只读剪贴板", IsChecked = curClip, Foreground = UiTheme.FgSecondary(GlassMode), Margin = new Thickness(0, 0, 14, 4) };
            var chkNet = new CheckBox { Content = "授权 HTTPS 白名单联网", IsChecked = curNet, Foreground = UiTheme.FgSecondary(GlassMode), Margin = new Thickness(0, 0, 0, 4) };
            permPanel.Children.Add(chkStats);
            permPanel.Children.Add(chkClip);
            permPanel.Children.Add(chkNet);
            rightStack.Children.Add(permPanel);

            // Collapsible Advanced Code Editor (clean by default; power users can expand anytime)
            var codeStack = new StackPanel { Margin = new Thickness(0, 6, 0, 0) };
            codeStack.Children.Add(new TextBlock { Text = "manifest.json（原生积木协议）", FontSize = 11, FontWeight = FontWeights.SemiBold, Foreground = UiTheme.FgSecondary(GlassMode), Margin = new Thickness(0, 0, 0, 4) });
            var manBox = new TextBox
            {
                Text = _studioDraftManifestJson ?? "",
                FontFamily = new FontFamily("Consolas"),
                FontSize = 11,
                Height = 128,
                AcceptsReturn = true,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                TextWrapping = TextWrapping.NoWrap,
                Background = UiTheme.InputBg(GlassMode),
                Foreground = UiTheme.FgPrimary(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(8, 6, 8, 6),
                Margin = new Thickness(0, 0, 0, 8)
            };
            manBox.TextChanged += delegate { _studioDraftManifestJson = manBox.Text; };
            codeStack.Children.Add(manBox);

            codeStack.Children.Add(new TextBlock { Text = "logic.js（QuickJS ES2020 隔离沙箱逻辑）", FontSize = 11, FontWeight = FontWeights.SemiBold, Foreground = UiTheme.FgSecondary(GlassMode), Margin = new Thickness(0, 0, 0, 4) });
            var jsBox = new TextBox
            {
                Text = _studioDraftLogicJs ?? "",
                FontFamily = new FontFamily("Consolas"),
                FontSize = 11,
                Height = 110,
                AcceptsReturn = true,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                TextWrapping = TextWrapping.NoWrap,
                Background = UiTheme.InputBg(GlassMode),
                Foreground = UiTheme.FgPrimary(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(8, 6, 8, 6),
                Margin = new Thickness(0, 0, 0, 8)
            };
            jsBox.TextChanged += delegate { _studioDraftLogicJs = jsBox.Text; };
            codeStack.Children.Add(jsBox);

            var refreshPreviewBtn = MakeActionBtn("▶ 校验并刷新预览", "#334155", "#FFFFFF", null);
            codeStack.Children.Add(refreshPreviewBtn);

            var codeExpander = new Expander
            {
                Header = new TextBlock
                {
                    Text = "查看 / 微调底层代码（manifest.json & logic.js）",
                    FontSize = 11.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = UiTheme.FgSecondary(GlassMode)
                },
                IsExpanded = false,
                Content = codeStack,
                Foreground = UiTheme.FgSecondary(GlassMode),
                Margin = new Thickness(0, 2, 0, 0)
            };
            rightStack.Children.Add(codeExpander);

            Action renderPreview = delegate
            {
                if (string.IsNullOrWhiteSpace(manBox.Text))
                {
                    validateText.Text = "在上方输入一句话并点击「一键 AI 生成」，生成的液态玻璃工具将在此实时预览。";
                    validateText.Foreground = UiTheme.FgSecondary(GlassMode);
                    previewCenter.Child = new TextBlock
                    {
                        Text = "✨ 等待一句话生成工具预览",
                        Foreground = UiTheme.BrushHex("#CBD5E1"),
                        FontSize = 13,
                        FontWeight = FontWeights.Medium
                    };
                    return;
                }

                if (CustomWidgetStudioService.ValidateAndDryRun(manBox.Text, jsBox.Text, out CustomWidgetManifest parsed, out string stateJson, out List<string> errs))
                {
                    validateText.Text = string.Format("✓ 协议校验 & QuickJS 试运行通过（尺寸 {0}×{1} · 刷新 {2}s）",
                        parsed.Width, parsed.Height, parsed.RefreshSeconds);
                    validateText.Foreground = UiTheme.FgSuccess(GlassMode);
                    string skin = (_engine.Config.Widgets != null && !string.IsNullOrEmpty(_engine.Config.Widgets.MaterialStyle))
                        ? _engine.Config.Widgets.MaterialStyle : "liquid";
                    var hostTree = DeclarativeWidgetRenderer.BuildTree(parsed, stateJson, null);
                    var glass = LiquidGlassChrome.CreateSurface(skin, Math.Max(14, parsed.CornerRadius), 0.96, hostTree, true, false);
                    glass.Root.Width = parsed.Width;
                    glass.Root.Height = parsed.Height;
                    previewCenter.Child = glass.Root;
                }
                else
                {
                    validateText.Text = "✗ 校验未通过：" + string.Join("；", errs);
                    validateText.Foreground = UiTheme.BrushHex("#F87171");
                    previewCenter.Child = new TextBlock { Text = "预览暂不可用，请检查上方错误提示", Foreground = UiTheme.BrushHex("#CBD5E1"), FontSize = 12 };
                }
            };
            renderPreview();

            refreshPreviewBtn.Click += delegate { renderPreview(); };

            Action<bool> saveDraft = delegate(bool enableOnDesktop)
            {
                if (string.IsNullOrWhiteSpace(manBox.Text))
                {
                    showGenBanner("err", "还没有可保存的工具，请先点击「一键 AI 生成」或导入代码。");
                    return;
                }
                if (!CustomWidgetStudioService.ValidateAndDryRun(manBox.Text, jsBox.Text, out CustomWidgetManifest parsed, out _, out List<string> errs))
                {
                    validateText.Text = "✗ 无法保存：" + string.Join("；", errs);
                    validateText.Foreground = UiTheme.BrushHex("#F87171");
                    codeExpander.IsExpanded = true;
                    return;
                }
                bool sameExisting = activePkg != null && activePkg.Manifest != null && activePkg.Meta != null
                    && string.Equals(activePkg.Manifest.Id, parsed.Id, StringComparison.OrdinalIgnoreCase);
                var pkgToSave = new CustomWidgetPackage
                {
                    Manifest = parsed,
                    ManifestJson = CustomWidgetProtocol.SerializeManifest(parsed),
                    LogicJs = jsBox.Text,
                    Meta = new CustomWidgetUserMeta
                    {
                        Enabled = enableOnDesktop,
                        PosX = sameExisting ? activePkg.Meta.PosX : -1,
                        PosY = sameExisting ? activePkg.Meta.PosY : -1,
                        GrantSystemStats = chkStats.IsChecked == true || (parsed.Permissions != null && parsed.Permissions.SystemStats && !sameExisting),
                        GrantClipboardRead = chkClip.IsChecked == true,
                        GrantNetwork = chkNet.IsChecked == true
                    }
                };
                CustomWidgetStudioService.SavePackage(_engine.DataDir, pkgToSave);
                _studioSelectedId = parsed.Id;
                _studioDraftManifestJson = pkgToSave.ManifestJson;
                _studioDraftLogicJs = pkgToSave.LogicJs;
                NotifyCustomWidgetsChanged();
                RenderActiveTab();
                SetStatus(enableOnDesktop
                    ? ("已保存并贴到桌面，同时同步至「桌面美化 → 桌面组件」：" + parsed.Name)
                    : ("已保存到「桌面美化 → 桌面组件」：" + parsed.Name));
            };

            savePinBtn.Click += delegate { saveDraft(true); };
            saveOnlyBtn.Click += delegate { saveDraft(false); };

            exportBtn.Click += delegate
            {
                if (!CustomWidgetStudioService.ValidateAndDryRun(manBox.Text, jsBox.Text, out CustomWidgetManifest parsed, out _, out List<string> errs))
                {
                    SetStatus("请先生成或修复校验错误再导出");
                    return;
                }
                var dlg = new SaveFileDialog
                {
                    Filter = "DeskPilot 小组件包 (*.dpwidget)|*.dpwidget",
                    FileName = parsed.Id + ".dpwidget"
                };
                if (dlg.ShowDialog() == true)
                {
                    CustomWidgetStudioService.ExportDpwidget(new CustomWidgetPackage
                    {
                        Manifest = parsed,
                        ManifestJson = CustomWidgetProtocol.SerializeManifest(parsed),
                        LogicJs = jsBox.Text
                    }, dlg.FileName);
                    SetStatus("已导出组件包：" + Path.GetFileName(dlg.FileName));
                }
            };

            Func<System.Threading.Tasks.Task> runAiGenerateAsync = async delegate
            {
                if (_studioGenerating) return;
                string prompt = (promptBox.Text ?? "").Trim();
                if (string.IsNullOrWhiteSpace(prompt))
                {
                    showGenBanner("err", "请先在上方输入框用一句话描述你想要的小工具。");
                    return;
                }

                _studioGenerating = true;
                genBtn.IsEnabled = false;
                cancelBtn.Visibility = Visibility.Visible;
                string stageMsg = "正在连接 AI 生成工具界面与脚本...";
                var sw = Stopwatch.StartNew();
                genBtn.Content = "⏳ 生成中 (0s)...";
                showGenBanner("busy", "⏳ " + stageMsg + "（已用 0s）");
                SetStatus("正在请求 AI 生成液态玻璃小工具...");

                var tickTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
                tickTimer.Tick += delegate
                {
                    int sec = (int)sw.Elapsed.TotalSeconds;
                    genBtn.Content = string.Format("⏳ 生成中 ({0}s)...", sec);
                    showGenBanner("busy", string.Format("⏳ {0}（已用 {1}s）", stageMsg, sec));
                };
                tickTimer.Start();

                if (_studioGenCts != null)
                {
                    try { _studioGenCts.Dispose(); }
                    catch (Exception diagEx) { DiagLog.Swallow("MainWindow.WidgetStudio.DisposeGenCts", diagEx); }
                }
                _studioGenCts = new CancellationTokenSource();
                var cts = _studioGenCts;

                try
                {
                    var aiCfg = _engine.GetAiConfigSnapshot();
                    var res = await CustomWidgetStudioService.GenerateWidgetWithAiAsync(
                        aiCfg,
                        prompt,
                        cts.Token,
                        delegate(string msg)
                        {
                            stageMsg = msg;
                            Dispatcher.BeginInvoke(new Action(delegate
                            {
                                int sec = (int)sw.Elapsed.TotalSeconds;
                                showGenBanner("busy", string.Format("⏳ {0}（已用 {1}s）", stageMsg, sec));
                            }));
                        });

                    if (_isClosed) return;
                    if (!res.Success)
                    {
                        showGenBanner("err", "✗ 生成失败：" + res.Error);
                        validateText.Text = "✗ " + res.Error;
                        validateText.Foreground = UiTheme.BrushHex("#F87171");
                        SetStatus("AI 生成失败：" + res.Error);
                        return;
                    }

                    _studioDraftManifestJson = res.ManifestJson;
                    _studioDraftLogicJs = res.LogicJs;
                    manBox.Text = res.ManifestJson;
                    jsBox.Text = res.LogicJs;
                    renderPreview();
                    string okMsg = res.SelfRepaired
                        ? string.Format("✓ 已生成「{0}」（自动修复 1 次并通过沙箱校验，用时 {1:F1}s）！点击下方「📌 保存并贴桌面」即可上桌并同步到「桌面美化 → 桌面组件」。",
                            res.ParsedManifest.Name, sw.Elapsed.TotalSeconds)
                        : string.Format("✓ 已生成「{0}」（通过沙箱校验，用时 {1:F1}s）！点击下方「📌 保存并贴桌面」即可上桌并同步到「桌面美化 → 桌面组件」。",
                            res.ParsedManifest.Name, sw.Elapsed.TotalSeconds);
                    showGenBanner("ok", okMsg);
                    SetStatus("AI 生成成功：" + res.ParsedManifest.Name);
                }
                catch (Exception ex)
                {
                    string errText = "AI 生成异常：" + DiagLog.Sanitize(ex.Message);
                    showGenBanner("err", "✗ " + errText);
                    SetStatus(errText);
                }
                finally
                {
                    tickTimer.Stop();
                    _studioGenerating = false;
                    genBtn.IsEnabled = true;
                    genBtn.Content = "✨ 一键 AI 生成";
                    cancelBtn.Visibility = Visibility.Collapsed;
                }
            };

            genBtn.Click += async delegate { await runAiGenerateAsync(); };
            promptBox.PreviewKeyDown += async delegate(object s, KeyEventArgs ev)
            {
                if (ev.Key == Key.Enter && (Keyboard.Modifiers & ModifierKeys.Control) == ModifierKeys.Control)
                {
                    ev.Handled = true;
                    await runAiGenerateAsync();
                }
            };

            rightCard.Child = rightStack;
            Grid.SetColumn(rightCard, 2);
            mainGrid.Children.Add(rightCard);
            outer.Children.Add(mainGrid);

            var sv = new ScrollViewer
            {
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                Content = outer
            };

            return showBackHeader
                ? WrapWithBackHeader("一句话出工具", sv, delegate { OpenSettingsSection("widgets"); })
                : sv;
        }

        private void ImportFromClipboardText()
        {
            try
            {
                string raw = Clipboard.ContainsText() ? Clipboard.GetText() : "";
                if (!CustomWidgetProtocol.TryParseAiGeneratedBundle(raw, out string man, out string js, out string parseErr))
                {
                    SetStatus("剪贴板导入失败：" + parseErr);
                    return;
                }
                if (!CustomWidgetStudioService.ValidateAndDryRun(man, js, out CustomWidgetManifest parsed, out _, out List<string> errs))
                {
                    SetStatus("代码校验未通过：" + string.Join("；", errs));
                    return;
                }
                _studioDraftManifestJson = CustomWidgetProtocol.SerializeManifest(parsed);
                _studioDraftLogicJs = js;
                RenderActiveTab();
                SetStatus("已从剪贴板导入并通过沙箱校验：" + parsed.Name + "（点击「保存并贴桌面」即可启用并同步至桌面组件）");
            }
            catch (Exception ex) { SetStatus("导入异常：" + ex.Message); }
        }

        private void ImportFromDpwidgetFile()
        {
            var dlg = new OpenFileDialog
            {
                Filter = "DeskPilot 小组件包 (*.dpwidget)|*.dpwidget"
            };
            if (dlg.ShowDialog() != true) return;
            var pkg = CustomWidgetStudioService.ImportDpwidget(dlg.FileName, out List<string> errs);
            if (pkg == null)
            {
                SetStatus("导入 .dpwidget 失败：" + string.Join("；", errs));
                return;
            }
            CustomWidgetStudioService.SavePackage(_engine.DataDir, pkg);
            _studioSelectedId = pkg.Manifest.Id;
            _studioDraftManifestJson = pkg.ManifestJson;
            _studioDraftLogicJs = pkg.LogicJs;
            NotifyCustomWidgetsChanged();
            RenderActiveTab();
            SetStatus("已安全导入 .dpwidget 并同步至「桌面美化 → 桌面组件」（权限默认全关）：" + pkg.Manifest.Name);
        }

        internal void ExerciseStudioViewForTest()
        {
            var view = BuildWidgetStudioView(false);
            if (view == null) throw new Exception("Widget studio view returned null");
            var widgetsView = BuildWidgetsCatalogView();
            if (widgetsView == null) throw new Exception("Widgets catalog view returned null");
        }
    }
}
