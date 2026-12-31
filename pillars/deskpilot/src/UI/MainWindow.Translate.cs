using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading;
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
        private string _translateSourceDraft = "";
        private string _translateResultDraft = "";
        private string _translateMetaText = "";
        private bool _translateHistoryOpen;
        private bool _translateBusy;
        private bool _suppressTranslateAutoTrigger;
        private CancellationTokenSource _translateCts;
        private System.Windows.Threading.DispatcherTimer _translateDebounceTimer;
        private static readonly List<TranslateHistoryItem> _translateHistory = new List<TranslateHistoryItem>();

        private TextBox _trSourceBox;
        private TextBox _trResultBox;
        private TextBlock _trSourcePlaceholder;
        private TextBlock _trResultPlaceholder;
        private TextBlock _trCharCountText;
        private TextBlock _trStatusBadgeText;
        private Button _trTranslateBtn;
        private Button _trCopyBtn;
        private Border _trErrorBanner;
        private TextBlock _trErrorText;

        private TranslateConfig EnsureTranslateConfig()
        {
            if (_engine.Config.Translate == null)
                _engine.Config.Translate = new TranslateConfig();
            return _engine.Config.Translate;
        }

        private void ReleaseTranslateReferences()
        {
            _trSourceBox = null;
            _trResultBox = null;
            _trSourcePlaceholder = null;
            _trResultPlaceholder = null;
            _trCharCountText = null;
            _trStatusBadgeText = null;
            _trTranslateBtn = null;
            _trCopyBtn = null;
            _trErrorBanner = null;
            _trErrorText = null;
        }

        private void CancelTextTranslation()
        {
            if (_translateDebounceTimer != null) _translateDebounceTimer.Stop();
            if (_translateCts != null)
            {
                try { _translateCts.Cancel(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Translate.CancelTextTranslation", diagEx); }
                try { _translateCts.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Translate.CancelTextTranslation", diagEx); }
                _translateCts = null;
            }
            _translateBusy = false;
        }

        internal static void AddTranslateHistoryStatic(TranslateHistoryItem item)
        {
            if (item == null || string.IsNullOrWhiteSpace(item.TranslatedText)) return;
            _translateHistory.Insert(0, item);
            while (_translateHistory.Count > 30)
                _translateHistory.RemoveAt(_translateHistory.Count - 1);
        }

        public void RecordTranslateHistory(TranslateHistoryItem item)
        {
            if (item == null || string.IsNullOrWhiteSpace(item.TranslatedText)) return;
            Dispatcher.BeginInvoke(new Action(delegate
            {
                AddTranslateHistoryStatic(item);
                if (!_isClosed && _activeTab == 8 && _translateHistoryOpen && IsVisible)
                    RenderActiveTab();
            }));
        }

        public void OpenTranslateWithText(string sourceText, string translatedText)
        {
            _translateSourceDraft = sourceText ?? "";
            _translateResultDraft = translatedText ?? "";
            _translateMetaText = string.IsNullOrWhiteSpace(translatedText) ? "" : "来自截屏翻译 · 可继续编辑重译";
            OpenToTab(8);
        }

        public void RefreshTranslateTabIfActive()
        {
            if (_activeTab == 8 && IsVisible)
            {
                RebuildNav();
                RenderActiveTab();
            }
        }

        private UIElement BuildAiTranslateView()
        {
            string mode = GlassMode;
            bool day = UiTheme.IsDay(mode);
            var tCfg = EnsureTranslateConfig();
            var aiCfg = _engine.GetAiConfigSnapshot();
            bool hasKey = !string.IsNullOrWhiteSpace(aiCfg.ApiKey)
                || ((aiCfg.BaseUrl ?? "").IndexOf("localhost", StringComparison.OrdinalIgnoreCase) >= 0)
                || ((aiCfg.BaseUrl ?? "").IndexOf("127.0.0.1", StringComparison.OrdinalIgnoreCase) >= 0);

            var root = new Grid();
            root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Header toolbar
            root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto }); // Optional API key / error alert banner
            root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) }); // Two-pane workspace + optional history drawer

            // =========================================================================
            // Row 0: Sleek Youdao-inspired Language, Scene, Model & Screenshot Toolbar
            // =========================================================================
            var toolbarCard = new Border
            {
                CornerRadius = new CornerRadius(16),
                Background = UiTheme.CardBg(mode),
                BorderBrush = UiTheme.JadeCardRim(mode),
                BorderThickness = new Thickness(1.1),
                Padding = new Thickness(12, 9, 12, 9),
                Margin = new Thickness(0, 0, 0, 10)
            };

            var toolDock = new DockPanel { LastChildFill = true };

            // Right group: Scene + Model Tier [标准|高级] + Screenshot button + Settings + History
            var rightTools = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(rightTools, Dock.Right);

            // Scene Selector (like Youdao "通用场景 ▾")
            var sceneCombo = new ComboBox
            {
                Width = 88,
                Height = 29,
                FontSize = 11.5,
                Margin = new Thickness(0, 0, 6, 0),
                VerticalContentAlignment = VerticalAlignment.Center,
                ToolTip = "选择翻译专业领域，DeepSeek 将自动适配术语与语境"
            };
            for (int i = 0; i < DeepSeekTranslateService.Scenes.Length; i++)
            {
                var sc = DeepSeekTranslateService.Scenes[i];
                sceneCombo.Items.Add(new ComboBoxItem { Content = sc.Label, Tag = sc.Code });
                if (sc.Code == tCfg.Scene) sceneCombo.SelectedIndex = i;
            }
            if (sceneCombo.SelectedIndex < 0) sceneCombo.SelectedIndex = 0;
            sceneCombo.SelectionChanged += delegate
            {
                var sel = sceneCombo.SelectedItem as ComboBoxItem;
                if (sel == null || sel.Tag == null) return;
                tCfg.Scene = sel.Tag.ToString();
                _engine.SaveConfig();
                if (!string.IsNullOrWhiteSpace(_translateSourceDraft))
                    StartTextTranslationAsync();
            };
            rightTools.Children.Add(sceneCombo);

            // AI Model Segmented Pill: [标准 | 高级] (mirrors Youdao's "AI模型 [标准|高级]")
            rightTools.Children.Add(new TextBlock
            {
                Text = "AI模型",
                FontSize = 11.5,
                Foreground = UiTheme.FgMuted(mode),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(2, 0, 6, 0)
            });

            var tierWrap = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = day ? UiTheme.BrushHex("#E2EEF6", 190) : UiTheme.BrushHex("#081324", 150),
                BorderBrush = day ? UiTheme.BrushHex("#94B4CC", 110) : UiTheme.BrushHex("#FFFFFF", 30),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(2),
                Margin = new Thickness(0, 0, 10, 0)
            };
            var tierStack = new StackPanel { Orientation = Orientation.Horizontal };
            bool isAdv = string.Equals(tCfg.ModelTier, "advanced", StringComparison.OrdinalIgnoreCase);

            var stdBtn = MakeTierSegmentBtn("标准", !isAdv, "DeepSeek-Chat：极速流式响应，日常与专业翻译准确自然", delegate
            {
                if (tCfg.ModelTier == "standard") return;
                tCfg.ModelTier = "standard";
                _engine.SaveConfig();
                RenderActiveTab();
                if (!string.IsNullOrWhiteSpace(_translateSourceDraft)) StartTextTranslationAsync();
            });
            var advBtn = MakeTierSegmentBtn("高级", isAdv, "DeepSeek-Reasoner：深度语义推理，长难句/学术/技术文档更精准", delegate
            {
                if (tCfg.ModelTier == "advanced") return;
                tCfg.ModelTier = "advanced";
                _engine.SaveConfig();
                RenderActiveTab();
                if (!string.IsNullOrWhiteSpace(_translateSourceDraft)) StartTextTranslationAsync();
            });
            tierStack.Children.Add(stdBtn);
            tierStack.Children.Add(advBtn);
            tierWrap.Child = tierStack;
            rightTools.Children.Add(tierWrap);

            // Prominent Screenshot Translate button
            bool hkFailed = tCfg.GlobalHotkeyEnabled && !string.IsNullOrEmpty(tCfg.ScreenshotHotkey) && !string.IsNullOrEmpty(Program.TranslateHotkeyError);
            string hkLabel = tCfg.GlobalHotkeyEnabled && !string.IsNullOrEmpty(tCfg.ScreenshotHotkey)
                ? (hkFailed ? string.Format("📷 截屏翻译 ({0} 冲突)", tCfg.ScreenshotHotkey) : string.Format("📷 截屏翻译 ({0})", tCfg.ScreenshotHotkey))
                : "📷 截屏翻译";
            var screenBtn = MakeActionBtn(hkLabel, hkFailed ? "#D97706" : "#0284C7", "#FFFFFF", delegate
            {
                if (_onStartScreenshotTranslate != null) _onStartScreenshotTranslate();
            });
            screenBtn.ToolTip = hkFailed
                ? (Program.TranslateHotkeyError + "（点击此按钮仍可立即截屏翻译，或点右侧设置更换快捷键）")
                : "框选屏幕任意区域，高精度识别文字并由 DeepSeek 纠错翻译，直接原位覆盖显示";
            rightTools.Children.Add(screenBtn);

            // DeepSeek Config button
            var cfgBtn = MakeActionBtn(
                hasKey ? "⚙ DeepSeek" : "⚙ 配置密钥",
                hasKey ? "#1E293B" : "#D97706",
                "#FFFFFF",
                ShowTranslateSettingsDialog);
            cfgBtn.ToolTip = hasKey ? "管理 DeepSeek API Key、截屏快捷键与翻译习惯" : "尚未填写 DeepSeek API Key，点击立即配置（DPAPI 本机加密保存）";
            rightTools.Children.Add(cfgBtn);

            // History Drawer Toggle button
            var histBtn = MakeActionBtn(
                _translateHistoryOpen ? "🕒 隐藏历史" : string.Format("🕒 历史({0})", _translateHistory.Count),
                _translateHistoryOpen ? "#0F766E" : "#1E293B",
                "#FFFFFF",
                delegate
                {
                    _translateHistoryOpen = !_translateHistoryOpen;
                    RenderActiveTab();
                });
            histBtn.Margin = new Thickness(0);
            rightTools.Children.Add(histBtn);

            // Left group: [Source Lang ▾] ⇄ [Target Lang ▾]
            var leftLangs = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };

            var srcCombo = new ComboBox
            {
                Width = 122,
                Height = 29,
                FontSize = 12,
                VerticalContentAlignment = VerticalAlignment.Center,
                ToolTip = "源语言（默认自动检测，支持菲律宾语/Tagalog 等 24 种语言）"
            };
            for (int i = 0; i < DeepSeekTranslateService.SourceLanguages.Length; i++)
            {
                var lg = DeepSeekTranslateService.SourceLanguages[i];
                srcCombo.Items.Add(new ComboBoxItem { Content = lg.Label, Tag = lg.Code });
                if (lg.Code == tCfg.SourceLang) srcCombo.SelectedIndex = i;
            }
            if (srcCombo.SelectedIndex < 0) srcCombo.SelectedIndex = 0;
            srcCombo.SelectionChanged += delegate
            {
                var sel = srcCombo.SelectedItem as ComboBoxItem;
                if (sel == null || sel.Tag == null) return;
                tCfg.SourceLang = sel.Tag.ToString();
                _engine.SaveConfig();
                if (!string.IsNullOrWhiteSpace(_translateSourceDraft)) StartTextTranslationAsync();
            };
            leftLangs.Children.Add(srcCombo);

            var swapBtn = MakeTinyBtn("⇄", delegate
            {
                string prevSrc = tCfg.SourceLang;
                string prevDst = tCfg.TargetLang;
                if (prevSrc == "auto")
                {
                    tCfg.TargetLang = (prevDst == "zh") ? "en" : "zh";
                }
                else if (prevDst == "auto")
                {
                    tCfg.SourceLang = "auto";
                    tCfg.TargetLang = (prevSrc == "zh") ? "en" : "zh";
                }
                else
                {
                    tCfg.SourceLang = prevDst;
                    tCfg.TargetLang = prevSrc;
                }
                if (!string.IsNullOrWhiteSpace(_translateResultDraft))
                {
                    _translateSourceDraft = _translateResultDraft;
                    _translateResultDraft = "";
                }
                _engine.SaveConfig();
                RenderActiveTab();
                if (!string.IsNullOrWhiteSpace(_translateSourceDraft)) StartTextTranslationAsync();
            });
            swapBtn.Width = 28;
            swapBtn.Height = 28;
            swapBtn.Margin = new Thickness(7, 0, 7, 0);
            swapBtn.ToolTip = "互换源语言与目标语言";
            leftLangs.Children.Add(swapBtn);

            var dstCombo = new ComboBox
            {
                Width = 126,
                Height = 29,
                FontSize = 12,
                VerticalContentAlignment = VerticalAlignment.Center,
                ToolTip = "目标语言（支持菲律宾语/Tagalog、简体中文、东南亚及全球 24 种语言）"
            };
            for (int i = 0; i < DeepSeekTranslateService.TargetLanguages.Length; i++)
            {
                var lg = DeepSeekTranslateService.TargetLanguages[i];
                dstCombo.Items.Add(new ComboBoxItem { Content = lg.Label, Tag = lg.Code });
                if (lg.Code == tCfg.TargetLang) dstCombo.SelectedIndex = i;
            }
            if (dstCombo.SelectedIndex < 0) dstCombo.SelectedIndex = 0;
            dstCombo.SelectionChanged += delegate
            {
                var sel = dstCombo.SelectedItem as ComboBoxItem;
                if (sel == null || sel.Tag == null) return;
                tCfg.TargetLang = sel.Tag.ToString();
                _engine.SaveConfig();
                if (!string.IsNullOrWhiteSpace(_translateSourceDraft)) StartTextTranslationAsync();
            };
            leftLangs.Children.Add(dstCombo);

            toolDock.Children.Add(rightTools);
            toolDock.Children.Add(leftLangs);
            toolbarCard.Child = toolDock;
            Grid.SetRow(toolbarCard, 0);
            root.Children.Add(toolbarCard);

            // =========================================================================
            // Row 1: Inline Warning / Error Banner (API key hint, hotkey conflict, or runtime API error)
            // =========================================================================
            string initBannerText = !hasKey
                ? "尚未配置 DeepSeek API Key：请点击右上角「⚙ 配置密钥」填入您的 DeepSeek Key（采用 Windows DPAPI 本机加密存储，文本翻译与截屏翻译共用）。"
                : (hkFailed ? ("⚠ " + Program.TranslateHotkeyError + " — 请点击右侧「更换快捷键」选择未占用的组合键。") : "");
            bool showInitBanner = !string.IsNullOrEmpty(initBannerText);
            _trErrorText = new TextBlock
            {
                Text = initBannerText,
                Foreground = day ? UiTheme.BrushHex("#92400E") : UiTheme.BrushHex("#FDE68A"),
                FontSize = 11.5,
                TextWrapping = TextWrapping.Wrap,
                VerticalAlignment = VerticalAlignment.Center
            };
            var errDock = new DockPanel();
            if (!hasKey || hkFailed)
            {
                var quickKeyBtn = MakeActionBtn(!hasKey ? "立即配置 DeepSeek Key" : "更换快捷键", "#D97706", "#FFFFFF", ShowTranslateSettingsDialog);
                quickKeyBtn.Margin = new Thickness(10, 0, 0, 0);
                DockPanel.SetDock(quickKeyBtn, Dock.Right);
                errDock.Children.Add(quickKeyBtn);
            }
            errDock.Children.Add(_trErrorText);

            _trErrorBanner = new Border
            {
                CornerRadius = new CornerRadius(12),
                Background = day ? UiTheme.BrushHex("#FEF3C7", 215) : UiTheme.BrushHex("#78350F", 150),
                BorderBrush = UiTheme.BrushHex("#F59E0B", 160),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(12, 7, 12, 7),
                Margin = new Thickness(0, 0, 0, 10),
                Visibility = showInitBanner ? Visibility.Visible : Visibility.Collapsed,
                Child = errDock
            };
            Grid.SetRow(_trErrorBanner, 1);
            root.Children.Add(_trErrorBanner);

            // =========================================================================
            // Row 2: Main Two-Pane Translation Card + Optional Right History Drawer
            // =========================================================================
            var bodyGrid = new Grid();
            bodyGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            if (_translateHistoryOpen)
            {
                bodyGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(10) });
                bodyGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(250) });
            }

            // Main Youdao-style Split Card
            var splitCard = new Border
            {
                CornerRadius = new CornerRadius(18),
                Background = day ? UiTheme.BrushHex("#FFFFFF", 222) : UiTheme.CardBg(mode),
                BorderBrush = UiTheme.JadeCardRim(mode),
                BorderThickness = new Thickness(1.2),
                Padding = new Thickness(0)
            };

            var panes = new Grid();
            panes.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            panes.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1) });
            panes.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            // --- Left Pane: Source Input ---
            var leftPane = new Grid { Margin = new Thickness(16, 14, 14, 12) };
            leftPane.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
            leftPane.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

            var srcHost = new Grid();
            _trSourcePlaceholder = new TextBlock
            {
                Text = "输入或粘贴要翻译的文本…\n\n• 支持 Ctrl+V 粘贴后自动精准翻译\n• 按 Ctrl+Enter 立即翻译\n• 点击右上角「📷 截屏翻译」或按 " + tCfg.ScreenshotHotkey + " 随时框选屏幕翻译",
                FontSize = 14.5,
                LineHeight = 24,
                Foreground = UiTheme.FgMuted(mode),
                IsHitTestVisible = false,
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(4, 3, 4, 0),
                Visibility = string.IsNullOrEmpty(_translateSourceDraft) ? Visibility.Visible : Visibility.Collapsed
            };

            _trSourceBox = new TextBox
            {
                Text = _translateSourceDraft ?? "",
                AcceptsReturn = true,
                AcceptsTab = false,
                TextWrapping = TextWrapping.Wrap,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Foreground = UiTheme.FgPrimary(mode),
                CaretBrush = UiTheme.FgAccent(mode),
                FontSize = 15,
                Padding = new Thickness(2),
                VerticalContentAlignment = VerticalAlignment.Top,
                Tag = "KeepOverWallpaper" // Preserve transparent interior inside the clean card
            };
            _trSourceBox.TextChanged += OnTranslateSourceTextChanged;
            _trSourceBox.PreviewKeyDown += delegate(object s, KeyEventArgs e)
            {
                if (e.Key == Key.Return && (Keyboard.Modifiers & ModifierKeys.Control) == ModifierKeys.Control)
                {
                    e.Handled = true;
                    StartTextTranslationAsync();
                }
            };

            srcHost.Children.Add(_trSourcePlaceholder);
            srcHost.Children.Add(_trSourceBox);
            Grid.SetRow(srcHost, 0);
            leftPane.Children.Add(srcHost);

            // Left Pane Bottom Bar
            var leftBottom = new DockPanel { Margin = new Thickness(0, 10, 0, 0) };
            var leftBtns = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(leftBtns, Dock.Left);

            leftBtns.Children.Add(MakeActionBtn("📋 粘贴并翻译", "#1E293B", "#F8FAFC", delegate
            {
                try
                {
                    if (Clipboard.ContainsText())
                    {
                        string clip = Clipboard.GetText();
                        if (!string.IsNullOrWhiteSpace(clip))
                        {
                            _suppressTranslateAutoTrigger = true;
                            _trSourceBox.Text = clip;
                            _translateSourceDraft = clip;
                            _suppressTranslateAutoTrigger = false;
                            UpdateTranslateSourceHints();
                            StartTextTranslationAsync();
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Translate.BuildAiTranslateView", diagEx); }
            }));

            leftBtns.Children.Add(MakeActionBtn("✕ 清空", "#1E293B", "#F8FAFC", delegate
            {
                CancelTextTranslation();
                _suppressTranslateAutoTrigger = true;
                _translateSourceDraft = "";
                _translateResultDraft = "";
                _translateMetaText = "";
                if (_trSourceBox != null) _trSourceBox.Text = "";
                if (_trResultBox != null) _trResultBox.Text = "";
                _suppressTranslateAutoTrigger = false;
                UpdateTranslateSourceHints();
                UpdateTranslateActionButton();
            }));

            var leftRightArea = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, HorizontalAlignment = HorizontalAlignment.Right };
            DockPanel.SetDock(leftRightArea, Dock.Right);

            _trCharCountText = new TextBlock
            {
                Text = string.Format("{0} 字", (_translateSourceDraft ?? "").Length),
                FontSize = 11,
                Foreground = UiTheme.FgMuted(mode),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 10, 0)
            };
            leftRightArea.Children.Add(_trCharCountText);

            _trTranslateBtn = MakeActionBtn(_translateBusy ? "⏹ 停止" : "✨ 立即翻译", _translateBusy ? "#DC2626" : "#0284C7", "#FFFFFF", delegate
            {
                if (_translateBusy)
                {
                    CancelTextTranslation();
                    UpdateTranslateActionButton();
                    if (_trStatusBadgeText != null) _trStatusBadgeText.Text = "已停止翻译";
                }
                else
                {
                    StartTextTranslationAsync();
                }
            });
            _trTranslateBtn.Margin = new Thickness(0);
            leftRightArea.Children.Add(_trTranslateBtn);

            leftBottom.Children.Add(leftBtns);
            leftBottom.Children.Add(leftRightArea);
            Grid.SetRow(leftBottom, 1);
            leftPane.Children.Add(leftBottom);

            Grid.SetColumn(leftPane, 0);
            panes.Children.Add(leftPane);

            // --- Center Dashed Vertical Divider (Youdao signature aesthetic!) ---
            var dashedLine = new Line
            {
                X1 = 0,
                Y1 = 0,
                X2 = 0,
                Y2 = 2000,
                Stroke = day ? UiTheme.BrushHex("#CBD5E1", 210) : UiTheme.BrushHex("#FFFFFF", 36),
                StrokeThickness = 1,
                StrokeDashArray = new DoubleCollection { 4, 4 },
                Margin = new Thickness(0, 14, 0, 14),
                ClipToBounds = true
            };
            Grid.SetColumn(dashedLine, 1);
            panes.Children.Add(dashedLine);

            // --- Right Pane: DeepSeek Streaming Translation Result ---
            var rightPane = new Grid { Margin = new Thickness(16, 14, 16, 12) };
            rightPane.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
            rightPane.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

            var dstHost = new Grid();
            _trResultPlaceholder = new TextBlock
            {
                Text = "DeepSeek 译文将在此实时流式呈现…",
                FontSize = 14.5,
                Foreground = UiTheme.FgMuted(mode),
                IsHitTestVisible = false,
                Margin = new Thickness(4, 3, 4, 0),
                Visibility = string.IsNullOrEmpty(_translateResultDraft) ? Visibility.Visible : Visibility.Collapsed
            };

            _trResultBox = new TextBox
            {
                Text = _translateResultDraft ?? "",
                IsReadOnly = true,
                TextWrapping = TextWrapping.Wrap,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Foreground = UiTheme.FgPrimary(mode),
                FontSize = 15,
                Padding = new Thickness(2),
                VerticalContentAlignment = VerticalAlignment.Top,
                Tag = "KeepOverWallpaper"
            };

            dstHost.Children.Add(_trResultPlaceholder);
            dstHost.Children.Add(_trResultBox);
            Grid.SetRow(dstHost, 0);
            rightPane.Children.Add(dstHost);

            // Right Pane Bottom Bar
            var rightBottom = new DockPanel { Margin = new Thickness(0, 10, 0, 0) };
            _trStatusBadgeText = new TextBlock
            {
                Text = _translateMetaText ?? "",
                FontSize = 11,
                Foreground = UiTheme.FgAccent(mode),
                VerticalAlignment = VerticalAlignment.Center,
                TextTrimming = TextTrimming.CharacterEllipsis
            };
            DockPanel.SetDock(_trStatusBadgeText, Dock.Left);

            var rightBtns = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center, HorizontalAlignment = HorizontalAlignment.Right };
            DockPanel.SetDock(rightBtns, Dock.Right);

            rightBtns.Children.Add(MakeActionBtn("⇄ 回译校验", "#1E293B", "#F8FAFC", delegate
            {
                if (string.IsNullOrWhiteSpace(_translateResultDraft)) return;
                string prevOut = _translateResultDraft;
                tCfg.SourceLang = "auto";
                tCfg.TargetLang = DeepSeekTranslateService.IsPredominantlyChinese(prevOut) ? "en" : "zh";
                _engine.SaveConfig();
                _translateSourceDraft = prevOut;
                _translateResultDraft = "";
                RenderActiveTab();
                StartTextTranslationAsync();
            }));

            rightBtns.Children.Add(MakeActionBtn("🔄 重译", "#1E293B", "#F8FAFC", delegate
            {
                if (!string.IsNullOrWhiteSpace(_translateSourceDraft)) StartTextTranslationAsync();
            }));

            _trCopyBtn = MakeActionBtn("📋 复制译文", "#0F766E", "#FFFFFF", delegate
            {
                if (string.IsNullOrWhiteSpace(_translateResultDraft)) return;
                try
                {
                    Clipboard.SetText(_translateResultDraft);
                    _trCopyBtn.Content = "✓ 已复制";
                    SetStatus("已复制 DeepSeek 译文到剪贴板");
                    var t = new System.Windows.Threading.DispatcherTimer { Interval = TimeSpan.FromSeconds(1.5) };
                    t.Tick += delegate
                    {
                        t.Stop();
                        if (_trCopyBtn != null) _trCopyBtn.Content = "📋 复制译文";
                    };
                    t.Start();
                }
                catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Translate.BuildAiTranslateView", diagEx); }
            });
            _trCopyBtn.Margin = new Thickness(0);
            rightBtns.Children.Add(_trCopyBtn);

            rightBottom.Children.Add(rightBtns);
            rightBottom.Children.Add(_trStatusBadgeText);
            Grid.SetRow(rightBottom, 1);
            rightPane.Children.Add(rightBottom);

            Grid.SetColumn(rightPane, 2);
            panes.Children.Add(rightPane);

            splitCard.Child = panes;
            Grid.SetColumn(splitCard, 0);
            bodyGrid.Children.Add(splitCard);

            // Optional Right History Drawer
            if (_translateHistoryOpen)
            {
                var histCard = BuildTranslateHistoryPanel(mode, day);
                Grid.SetColumn(histCard, 2);
                bodyGrid.Children.Add(histCard);
            }

            Grid.SetRow(bodyGrid, 2);
            root.Children.Add(bodyGrid);

            return root;
        }

        private Button MakeTierSegmentBtn(string label, bool active, string tip, Action onClick)
        {
            bool day = UiTheme.IsDay(GlassMode);
            var btn = new Button
            {
                Content = label,
                Padding = new Thickness(10, 4, 10, 4),
                FontSize = 11.5,
                FontWeight = active ? FontWeights.Bold : FontWeights.Medium,
                Background = active
                    ? (day ? UiTheme.BrushHex("#FFFFFF", 250) : UiTheme.BrushHex("#0284C7", 230))
                    : Brushes.Transparent,
                Foreground = active
                    ? (day ? UiTheme.BrushHex("#0369A1") : Brushes.White)
                    : UiTheme.FgSecondary(GlassMode),
                BorderThickness = new Thickness(0),
                Cursor = Cursors.Hand,
                ToolTip = tip,
                Tag = "ColoredButton"
            };
            var tpl = new ControlTemplate(typeof(Button));
            var bd = new FrameworkElementFactory(typeof(Border));
            bd.SetValue(Border.CornerRadiusProperty, new CornerRadius(8));
            bd.SetValue(Border.BackgroundProperty, new TemplateBindingExtension(Button.BackgroundProperty));
            bd.SetValue(Border.PaddingProperty, new TemplateBindingExtension(Button.PaddingProperty));
            var cp = new FrameworkElementFactory(typeof(ContentPresenter));
            cp.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cp.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            bd.AppendChild(cp);
            tpl.VisualTree = bd;
            btn.Template = tpl;
            btn.Click += delegate { if (onClick != null) onClick(); };
            return btn;
        }
    }
}