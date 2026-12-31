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
        private UIElement BuildTranslateHistoryPanel(string mode, bool day)
        {
            var card = new Border
            {
                CornerRadius = new CornerRadius(16),
                Background = UiTheme.CardBg(mode),
                BorderBrush = UiTheme.JadeCardRim(mode),
                BorderThickness = new Thickness(1.1),
                Padding = new Thickness(10)
            };

            var dock = new DockPanel();
            var head = new DockPanel { Margin = new Thickness(2, 0, 2, 8) };
            DockPanel.SetDock(head, Dock.Top);

            var clearBtn = MakeActionBtn("清空", "#1E293B", "#E2E8F0", delegate
            {
                _translateHistory.Clear();
                RenderActiveTab();
            });
            clearBtn.Padding = new Thickness(7, 2.5, 7, 2.5);
            clearBtn.Margin = new Thickness(0);
            DockPanel.SetDock(clearBtn, Dock.Right);
            head.Children.Add(clearBtn);

            head.Children.Add(new TextBlock
            {
                Text = "🕒 最近翻译记录",
                FontSize = 12,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(mode),
                VerticalAlignment = VerticalAlignment.Center
            });
            dock.Children.Add(head);

            var stack = new StackPanel();
            if (_translateHistory.Count == 0)
            {
                stack.Children.Add(new TextBlock
                {
                    Text = "暂无翻译记录。\n文本翻译或截屏翻译完成后将自动记录在此（仅本次会话内存保存，关闭即清）。",
                    FontSize = 11.5,
                    Foreground = UiTheme.FgMuted(mode),
                    TextWrapping = TextWrapping.Wrap,
                    Margin = new Thickness(4, 12, 4, 0)
                });
            }
            else
            {
                for (int i = 0; i < _translateHistory.Count; i++)
                {
                    var item = _translateHistory[i];
                    var row = new Border
                    {
                        CornerRadius = new CornerRadius(10),
                        Background = day ? UiTheme.BrushHex("#FFFFFF", 180) : UiTheme.BrushHex("#081324", 130),
                        BorderBrush = day ? UiTheme.BrushHex("#CBD5E1", 120) : UiTheme.BrushHex("#FFFFFF", 22),
                        BorderThickness = new Thickness(1),
                        Padding = new Thickness(8, 6, 8, 6),
                        Margin = new Thickness(0, 0, 0, 6),
                        Cursor = Cursors.Hand
                    };
                    var sp = new StackPanel();
                    sp.Children.Add(new TextBlock
                    {
                        Text = string.Format("{0} · {1} · → {2}",
                            item.Mode == "screenshot" ? "📷 截屏" : "📝 文本",
                            item.Timestamp,
                            DeepSeekTranslateService.GetLanguageLabel(item.TargetLang)),
                        FontSize = 10,
                        Foreground = UiTheme.FgAccent(mode)
                    });
                    sp.Children.Add(new TextBlock
                    {
                        Text = TruncateOneLine(item.SourceText, 42),
                        FontSize = 11.5,
                        Foreground = UiTheme.FgSecondary(mode),
                        TextTrimming = TextTrimming.CharacterEllipsis,
                        Margin = new Thickness(0, 2, 0, 1)
                    });
                    sp.Children.Add(new TextBlock
                    {
                        Text = TruncateOneLine(item.TranslatedText, 48),
                        FontSize = 11.5,
                        FontWeight = FontWeights.SemiBold,
                        Foreground = UiTheme.FgPrimary(mode),
                        TextTrimming = TextTrimming.CharacterEllipsis
                    });
                    row.Child = sp;
                    row.MouseLeftButtonDown += delegate
                    {
                        _suppressTranslateAutoTrigger = true;
                        _translateSourceDraft = item.SourceText ?? "";
                        _translateResultDraft = item.TranslatedText ?? "";
                        _translateMetaText = string.Format("已载入 {0} 的翻译记录", item.Timestamp);
                        if (_trSourceBox != null) _trSourceBox.Text = _translateSourceDraft;
                        if (_trResultBox != null) _trResultBox.Text = _translateResultDraft;
                        if (_trStatusBadgeText != null) _trStatusBadgeText.Text = _translateMetaText;
                        _suppressTranslateAutoTrigger = false;
                        UpdateTranslateSourceHints();
                    };
                    stack.Children.Add(row);
                }
            }

            dock.Children.Add(new ScrollViewer { VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = stack });
            card.Child = dock;
            return card;
        }

        private static string TruncateOneLine(string s, int maxLen)
        {
            if (string.IsNullOrEmpty(s)) return "";
            string clean = s.Replace("\r", " ").Replace("\n", " ").Trim();
            return clean.Length <= maxLen ? clean : (clean.Substring(0, maxLen) + "…");
        }

        private void OnTranslateSourceTextChanged(object sender, TextChangedEventArgs e)
        {
            if (_trSourceBox == null) return;
            _translateSourceDraft = _trSourceBox.Text ?? "";
            UpdateTranslateSourceHints();

            if (_suppressTranslateAutoTrigger) return;
            var tCfg = EnsureTranslateConfig();
            if (!tCfg.AutoTranslateOnInput) return;

            if (_translateDebounceTimer == null)
            {
                _translateDebounceTimer = new System.Windows.Threading.DispatcherTimer
                {
                    Interval = TimeSpan.FromMilliseconds(650)
                };
                _translateDebounceTimer.Tick += delegate
                {
                    _translateDebounceTimer.Stop();
                    if (_activeTab == 8 && !string.IsNullOrWhiteSpace(_translateSourceDraft))
                        StartTextTranslationAsync();
                };
            }

            _translateDebounceTimer.Stop();
            if (string.IsNullOrWhiteSpace(_translateSourceDraft))
            {
                CancelTextTranslation();
                _translateResultDraft = "";
                _translateMetaText = "";
                if (_trResultBox != null) _trResultBox.Text = "";
                if (_trStatusBadgeText != null) _trStatusBadgeText.Text = "";
                UpdateTranslateSourceHints();
                UpdateTranslateActionButton();
                return;
            }
            _translateDebounceTimer.Start();
        }

        private void UpdateTranslateSourceHints()
        {
            if (_trSourcePlaceholder != null)
                _trSourcePlaceholder.Visibility = string.IsNullOrEmpty(_translateSourceDraft) ? Visibility.Visible : Visibility.Collapsed;
            if (_trResultPlaceholder != null)
                _trResultPlaceholder.Visibility = string.IsNullOrEmpty(_translateResultDraft) ? Visibility.Visible : Visibility.Collapsed;
            if (_trCharCountText != null)
                _trCharCountText.Text = string.Format("{0} 字", (_translateSourceDraft ?? "").Length);
        }

        private void UpdateTranslateActionButton()
        {
            if (_trTranslateBtn == null) return;
            _trTranslateBtn.Content = _translateBusy ? "⏹ 停止" : "✨ 立即翻译";
        }

        private void StartTextTranslationAsync()
        {
            StartTextTranslationInternalAsync().SafeFireAndForget("MainWindow.StartTextTranslationAsync");
        }

        private async Task StartTextTranslationInternalAsync()
        {
            string input = (_translateSourceDraft ?? "").Trim();
            if (string.IsNullOrEmpty(input)) return;

            CancelTextTranslation();
            _translateCts = new CancellationTokenSource();
            var ct = _translateCts.Token;
            _translateBusy = true;
            _translateResultDraft = "";
            UpdateTranslateActionButton();

            var tCfg = EnsureTranslateConfig();
            var aiCfg = _engine.GetAiConfigSnapshot();
            string modelName = DeepSeekTranslateService.ResolveModelName(aiCfg, tCfg.ModelTier);

            if (_trErrorBanner != null) _trErrorBanner.Visibility = Visibility.Collapsed;
            if (_trResultBox != null) _trResultBox.Text = "";
            if (_trResultPlaceholder != null) _trResultPlaceholder.Visibility = Visibility.Collapsed;
            if (_trStatusBadgeText != null) _trStatusBadgeText.Text = string.Format("✨ 正在连接 {0}…", modelName);

            var res = await DeepSeekTranslateService.TranslateTextStreamAsync(
                aiCfg,
                input,
                tCfg.SourceLang,
                tCfg.TargetLang,
                tCfg.Scene,
                tCfg.ModelTier,
                delegate(string delta)
                {
                    Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (ct.IsCancellationRequested) return;
                        _translateResultDraft += delta;
                        if (_trResultBox != null)
                        {
                            _trResultBox.Text = _translateResultDraft;
                            _trResultBox.ScrollToEnd();
                        }
                        if (_trResultPlaceholder != null)
                            _trResultPlaceholder.Visibility = Visibility.Collapsed;
                    }));
                },
                delegate(string stMsg)
                {
                    Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (!ct.IsCancellationRequested && _trStatusBadgeText != null)
                            _trStatusBadgeText.Text = stMsg;
                    }));
                },
                ct);

            if (ct.IsCancellationRequested) return;

            _translateBusy = false;
            UpdateTranslateActionButton();

            if (!res.Success)
            {
                if (_trErrorText != null) _trErrorText.Text = "⚠ " + res.Error;
                if (_trErrorBanner != null) _trErrorBanner.Visibility = Visibility.Visible;
                if (_trStatusBadgeText != null) _trStatusBadgeText.Text = "翻译未完成";
                UpdateTranslateSourceHints();
                SetStatus("AI 翻译失败：" + res.Error);
                return;
            }

            _translateResultDraft = res.TranslatedText ?? _translateResultDraft;
            if (_trResultBox != null) _trResultBox.Text = _translateResultDraft;
            UpdateTranslateSourceHints();

            string flipNote = res.AutoFlipped
                ? string.Format(" · 已智能互译为{0}", DeepSeekTranslateService.GetLanguageLabel(res.EffectiveTargetLang))
                : (" · → " + DeepSeekTranslateService.GetLanguageLabel(res.EffectiveTargetLang));
            _translateMetaText = string.Format("✓ {0} · {1}{2} · {3:0.0}s",
                res.ModelUsed,
                DeepSeekTranslateService.GetSceneLabel(tCfg.Scene),
                flipNote,
                res.ElapsedMs / 1000.0);
            if (_trStatusBadgeText != null) _trStatusBadgeText.Text = _translateMetaText;
            SetStatus("DeepSeek 翻译完成：" + _translateMetaText);

            RecordTranslateHistory(new TranslateHistoryItem
            {
                Id = Guid.NewGuid().ToString("N").Substring(0, 8),
                Timestamp = DateTime.Now.ToString("HH:mm:ss"),
                Mode = "text",
                SourceLang = tCfg.SourceLang,
                TargetLang = res.EffectiveTargetLang,
                Scene = tCfg.Scene,
                ModelTier = tCfg.ModelTier,
                SourceText = input,
                TranslatedText = _translateResultDraft
            });
        }

        private void ShowTranslateSettingsDialog()
        {
            string mode = GlassMode;
            bool day = UiTheme.IsDay(mode);
            var tCfg = EnsureTranslateConfig();
            var aiCfg = _engine.GetAiConfigSnapshot();

            var dlg = new Window
            {
                Owner = this,
                Title = "DeepSeek AI 翻译设置",
                Width = 540,
                SizeToContent = SizeToContent.Height,
                WindowStartupLocation = WindowStartupLocation.CenterOwner,
                ResizeMode = ResizeMode.NoResize,
                WindowStyle = WindowStyle.None,
                AllowsTransparency = true,
                Background = Brushes.Transparent,
                FontFamily = new FontFamily("Microsoft YaHei UI"),
                UseLayoutRounding = true,
                SnapsToDevicePixels = true
            };
            UiTheme.ApplyGlassControlStyles(dlg, mode);

            var wrap = new Grid { Margin = new Thickness(12) };
            var shadow = new Border
            {
                CornerRadius = new CornerRadius(18),
                Background = UiTheme.ShellWash(mode),
                Effect = UiTheme.WindowShadowFor(mode),
                IsHitTestVisible = false
            };
            var shell = new Border
            {
                CornerRadius = new CornerRadius(18),
                Background = UiTheme.ShellWash(mode),
                BorderBrush = UiTheme.GlassRimHighlight(mode),
                BorderThickness = new Thickness(1.4),
                Padding = new Thickness(20, 16, 20, 18)
            };

            var sp = new StackPanel();
            var head = new DockPanel { Margin = new Thickness(0, 0, 0, 12) };
            head.MouseLeftButtonDown += delegate(object s, MouseButtonEventArgs e)
            {
                if (e.ButtonState == MouseButtonState.Pressed) { try { dlg.DragMove(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Translate.ShowTranslateSettingsDialog", diagEx); } }
            };
            var closeX = MakeTinyBtn("✕", delegate { dlg.Close(); });
            DockPanel.SetDock(closeX, Dock.Right);
            head.Children.Add(closeX);
            head.Children.Add(new TextBlock
            {
                Text = "⚙ DeepSeek AI 翻译与截屏配置",
                FontSize = 15,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(mode),
                VerticalAlignment = VerticalAlignment.Center
            });
            sp.Children.Add(head);

            sp.Children.Add(new TextBlock
            {
                Text = "API Key 采用 Windows DPAPI（当前用户级）加密持久化，绝不明文落盘或写入日志；同时复用于「自动守护 & AI」。",
                FontSize = 11.5,
                Foreground = UiTheme.FgSecondary(mode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 0, 0, 12)
            });

            // API Base URL
            sp.Children.Add(new TextBlock { Text = "DeepSeek API Base URL", FontSize = 11.5, Foreground = UiTheme.FgSecondary(mode), Margin = new Thickness(0, 0, 0, 4) });
            var urlBox = new TextBox
            {
                Text = string.IsNullOrWhiteSpace(aiCfg.BaseUrl) ? "https://api.deepseek.com/v1" : aiCfg.BaseUrl,
                Background = UiTheme.InputBg(mode),
                Foreground = UiTheme.FgPrimary(mode),
                CaretBrush = UiTheme.FgAccent(mode),
                BorderBrush = day ? UiTheme.BrushHex("#94B4CC", 140) : UiTheme.BrushHex("#FFFFFF", 36),
                Padding = new Thickness(9, 6, 9, 6),
                FontSize = 12.5,
                Margin = new Thickness(0, 0, 0, 10)
            };
            sp.Children.Add(urlBox);

            // API Key (PasswordBox with DPAPI protection)
            sp.Children.Add(new TextBlock { Text = "DeepSeek API Key（格式 sk-...）", FontSize = 11.5, Foreground = UiTheme.FgSecondary(mode), Margin = new Thickness(0, 0, 0, 4) });
            var keyBox = new PasswordBox
            {
                Password = aiCfg.ApiKey ?? "",
                Background = UiTheme.InputBg(mode),
                Foreground = UiTheme.FgPrimary(mode),
                CaretBrush = UiTheme.FgAccent(mode),
                BorderBrush = day ? UiTheme.BrushHex("#94B4CC", 140) : UiTheme.BrushHex("#FFFFFF", 36),
                Padding = new Thickness(9, 6, 9, 6),
                FontSize = 12.5,
                Margin = new Thickness(0, 0, 0, 12)
            };
            sp.Children.Add(keyBox);

            // Hotkey Settings
            var hkRow = new DockPanel { Margin = new Thickness(0, 0, 0, 8) };
            var cbHotkey = new CheckBox
            {
                Content = "启用全局截屏翻译快捷键（托盘后台随时触发）",
                IsChecked = tCfg.GlobalHotkeyEnabled,
                Foreground = UiTheme.FgPrimary(mode),
                FontSize = 12,
                VerticalAlignment = VerticalAlignment.Center
            };
            var hkCombo = new ComboBox
            {
                Width = 126,
                Height = 28,
                FontSize = 12,
                VerticalContentAlignment = VerticalAlignment.Center
            };
            string[] hkPresets = new[] { "Alt+Q", "Ctrl+Alt+D", "Alt+S", "Ctrl+Alt+A", "Ctrl+Shift+T", "F2", "F4" };
            for (int i = 0; i < hkPresets.Length; i++)
            {
                hkCombo.Items.Add(hkPresets[i]);
                if (string.Equals(hkPresets[i], tCfg.ScreenshotHotkey, StringComparison.OrdinalIgnoreCase))
                    hkCombo.SelectedIndex = i;
            }
            if (hkCombo.SelectedIndex < 0) hkCombo.SelectedIndex = 0;
            DockPanel.SetDock(hkCombo, Dock.Right);
            hkRow.Children.Add(hkCombo);
            hkRow.Children.Add(cbHotkey);
            sp.Children.Add(hkRow);

            var cbAutoInput = new CheckBox
            {
                Content = "输入或粘贴文本后自动触发翻译（停顿 0.65 秒自动译）",
                IsChecked = tCfg.AutoTranslateOnInput,
                Foreground = UiTheme.FgPrimary(mode),
                FontSize = 12,
                Margin = new Thickness(0, 2, 0, 6)
            };
            sp.Children.Add(cbAutoInput);

            var cbOverlayDefault = new CheckBox
            {
                Content = "截屏翻译默认以「原位覆盖译文」呈现（有道截屏体感，可随时一键切对照文本）",
                IsChecked = tCfg.DefaultOverlayMode,
                Foreground = UiTheme.FgPrimary(mode),
                FontSize = 12,
                Margin = new Thickness(0, 2, 0, 12)
            };
            sp.Children.Add(cbOverlayDefault);

            var testStatus = new TextBlock
            {
                Text = "",
                FontSize = 11.5,
                Foreground = UiTheme.FgAccent(mode),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 0, 0, 10)
            };
            sp.Children.Add(testStatus);

            var btnRow = new DockPanel();
            var testBtn = MakeActionBtn("🔌 测试 DeepSeek 连接", "#0F766E", "#FFFFFF", async delegate
            {
                testStatus.Foreground = UiTheme.FgAccent(mode);
                testStatus.Text = "正在测试连接 DeepSeek…";
                var probeAi = new AiConfig
                {
                    Enabled = true,
                    BaseUrl = urlBox.Text.Trim(),
                    ApiKey = keyBox.Password.Trim(),
                    Model = "deepseek-chat"
                };
                try
                {
                    string msg = await DeepSeekTranslateService.TestConnectionAsync(probeAi, CancellationToken.None);
                    testStatus.Foreground = UiTheme.FgSuccess(mode);
                    testStatus.Text = "✓ " + msg;
                }
                catch (Exception ex)
                {
                    testStatus.Foreground = UiTheme.BrushHex(day ? "#DC2626" : "#FDA4AF");
                    testStatus.Text = "✕ " + ex.Message;
                }
            });
            DockPanel.SetDock(testBtn, Dock.Left);

            var rightBtns = new StackPanel { Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right };
            DockPanel.SetDock(rightBtns, Dock.Right);
            rightBtns.Children.Add(MakeActionBtn("取消", "#1E293B", "#E2E8F0", delegate { dlg.Close(); }));
            var saveBtn = MakeActionBtn("保存配置", "#0284C7", "#FFFFFF", delegate
            {
                _engine.Config.Ai.BaseUrl = string.IsNullOrWhiteSpace(urlBox.Text) ? "https://api.deepseek.com/v1" : urlBox.Text.Trim();
                _engine.Config.Ai.ApiKey = (keyBox.Password ?? "").Trim();
                if (!string.IsNullOrWhiteSpace(_engine.Config.Ai.ApiKey))
                    _engine.Config.Ai.Enabled = true;

                tCfg.GlobalHotkeyEnabled = cbHotkey.IsChecked == true;
                tCfg.ScreenshotHotkey = hkCombo.SelectedItem != null ? hkCombo.SelectedItem.ToString() : "Alt+Q";
                tCfg.AutoTranslateOnInput = cbAutoInput.IsChecked == true;
                tCfg.DefaultOverlayMode = cbOverlayDefault.IsChecked == true;

                _engine.SaveConfig();
                if (_onSyncTranslateHotkey != null) _onSyncTranslateHotkey();
                if (_onRefreshTray != null) _onRefreshTray();
                RebuildNav();
                RenderActiveTab();
                if (tCfg.GlobalHotkeyEnabled && !string.IsNullOrEmpty(Program.TranslateHotkeyError))
                {
                    testStatus.Foreground = UiTheme.BrushHex(day ? "#DC2626" : "#FDA4AF");
                    testStatus.Text = "⚠ " + Program.TranslateHotkeyError + "，请下拉更换其他快捷键后再次保存。";
                    SetStatus(Program.TranslateHotkeyError);
                    return;
                }
                SetStatus(tCfg.GlobalHotkeyEnabled
                    ? string.Format("已加密保存 DeepSeek 配置，全局截屏快捷键 {0} 已就绪", tCfg.ScreenshotHotkey)
                    : "已加密保存 DeepSeek AI 翻译配置");
                dlg.Close();
            });
            saveBtn.Margin = new Thickness(0);
            rightBtns.Children.Add(saveBtn);

            btnRow.Children.Add(testBtn);
            btnRow.Children.Add(rightBtns);
            sp.Children.Add(btnRow);

            shell.Child = sp;
            wrap.Children.Add(shadow);
            wrap.Children.Add(shell);
            dlg.Content = wrap;

            dlg.KeyDown += delegate(object s, KeyEventArgs e)
            {
                if (e.Key == Key.Escape) dlg.Close();
            };
            dlg.ShowDialog();
        }
    }
}