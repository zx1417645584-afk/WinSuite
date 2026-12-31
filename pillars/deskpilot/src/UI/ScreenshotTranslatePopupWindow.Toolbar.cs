using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Effects;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;
using Brush = System.Windows.Media.Brush;
using Brushes = System.Windows.Media.Brushes;
using Color = System.Windows.Media.Color;
using FontFamily = System.Windows.Media.FontFamily;
using Point = System.Windows.Point;
using Rectangle = System.Windows.Shapes.Rectangle;


namespace DeskPilot
{
    public partial class ScreenshotTranslatePopupWindow
    {
        private void BuildFloatingToolbar()
        {
            Brush textFg = UiTheme.BrushHex("#E2E4E9");
            Brush iconFg = UiTheme.BrushHex("#D4D7DD");

            var barRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                VerticalAlignment = VerticalAlignment.Center
            };

            // 1. Source Language Dropdown ("检测到英语 ⌄")
            _srcLangText = new TextBlock
            {
                Text = "自动检测",
                FontSize = 12.5,
                Foreground = textFg,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 5, 0)
            };
            var srcBtnContent = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            srcBtnContent.Children.Add(_srcLangText);
            srcBtnContent.Children.Add(MakeChevronGlyph(UiTheme.BrushHex("#AEB3BC")));
            var btnSrcLang = MakeDarkFlatBtn(srcBtnContent, "选择源语言（默认自动检测）", new Thickness(7, 4, 7, 4), null);
            btnSrcLang.Click += delegate
            {
                ShowDarkOptionMenu(btnSrcLang, DeepSeekTranslateService.SourceLanguages, _sourceLang, delegate(string code)
                {
                    if (code == _sourceLang) return;
                    _sourceLang = code;
                    SaveTranslateLangConfig();
                    UpdateLanguageLabels();
                    StartOcrAndTranslateAsync();
                });
            };
            barRow.Children.Add(btnSrcLang);

            // 2. Swap Language Button ("⇄")
            var btnSwap = MakeDarkIconBtn(MakeSwapGlyph(iconFg), "互换源语言与目标语言", delegate
            {
                SwapLanguagesAndRetranslate();
            });
            btnSwap.Margin = new Thickness(1, 0, 1, 0);
            barRow.Children.Add(btnSwap);

            // 3. Target Language Dropdown ("简体中文 ⌄")
            _dstLangText = new TextBlock
            {
                Text = DeepSeekTranslateService.GetCompactLanguageLabel(_targetLang, true),
                FontSize = 12.5,
                Foreground = textFg,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 5, 0)
            };
            var dstBtnContent = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            dstBtnContent.Children.Add(_dstLangText);
            dstBtnContent.Children.Add(MakeChevronGlyph(UiTheme.BrushHex("#AEB3BC")));
            var btnDstLang = MakeDarkFlatBtn(dstBtnContent, "选择目标语言并立即重新翻译", new Thickness(7, 4, 7, 4), null);
            btnDstLang.Click += delegate
            {
                ShowDarkOptionMenu(btnDstLang, DeepSeekTranslateService.TargetLanguages, _targetLang, delegate(string code)
                {
                    if (code == _targetLang) return;
                    _targetLang = code;
                    SaveTranslateLangConfig();
                    UpdateLanguageLabels();
                    if (_ocrBlocks != null && _ocrBlocks.Count > 0) TranslateCurrentBlocksAsync("standard");
                    else StartOcrAndTranslateAsync();
                });
            };
            barRow.Children.Add(btnDstLang);

            barRow.Children.Add(MakeToolbarDivider());

            // 4. Compare Toggle ("对照 [○]")
            var cmpWrap = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            cmpWrap.Children.Add(new TextBlock
            {
                Text = "对照",
                FontSize = 12.5,
                Foreground = textFg,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 6, 0)
            });

            _compareKnob = new Ellipse
            {
                Width = 9,
                Height = 9,
                Fill = Brushes.Transparent,
                Stroke = UiTheme.BrushHex("#B8BCC4"),
                StrokeThickness = 1.4,
                HorizontalAlignment = HorizontalAlignment.Left,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(2, 0, 2, 0)
            };
            _compareTrack = new Border
            {
                Width = 28,
                Height = 15,
                CornerRadius = new CornerRadius(7.5),
                Background = Brushes.Transparent,
                BorderBrush = UiTheme.BrushHex("#7E838D"),
                BorderThickness = new Thickness(1.2),
                VerticalAlignment = VerticalAlignment.Center,
                Child = _compareKnob
            };
            cmpWrap.Children.Add(_compareTrack);
            var btnCompare = MakeDarkFlatBtn(cmpWrap, "开启/关闭 原图与译文对照视图", new Thickness(6, 4, 6, 4), delegate
            {
                _compareEnabled = !_compareEnabled;
                if (!_compareEnabled) _showOverlayImage = true;
                UpdateCompareToggleVisual();
                UpdateOverlayToggleVisual();
                RefreshDisplayedImage();
                RefreshComparePanelContent();
                ReflowLayout();
            });
            barRow.Children.Add(btnCompare);

            // 5. Overlay / Original Toggle Icon
            _btnOverlayToggle = MakeDarkIconBtn(MakeOverlayToggleGlyph(iconFg, true), "切换显示 译图 / 原图", delegate
            {
                if (_compareEnabled)
                {
                    _compareEnabled = false;
                    _showOverlayImage = true;
                }
                else
                {
                    _showOverlayImage = !_showOverlayImage;
                }
                UpdateCompareToggleVisual();
                UpdateOverlayToggleVisual();
                RefreshDisplayedImage();
                ReflowLayout();
                ShowToast(_showOverlayImage ? "当前：译图覆盖" : "当前：原图预览");
            });
            _btnOverlayToggle.Margin = new Thickness(4, 0, 2, 0);
            barRow.Children.Add(_btnOverlayToggle);

            // 6. Copy Translation Icon
            _btnCopyIcon = MakeDarkIconBtn(MakeCopyGlyph(iconFg), "复制译文 (Ctrl+C)", CopyTranslation);
            _btnCopyIcon.Margin = new Thickness(2, 0, 0, 0);
            barRow.Children.Add(_btnCopyIcon);

            barRow.Children.Add(MakeToolbarDivider());

            // 7. Open in Main Panel Icon
            var btnPopout = MakeDarkIconBtn(MakePopoutGlyph(iconFg), "发送到 AI 翻译主面板", delegate
            {
                string orig = _lastResult != null ? (_lastResult.OriginalText ?? "") : "";
                string trans = _lastResult != null ? (_lastResult.TranslatedText ?? "") : "";
                if (_onOpenInMainTab != null) _onOpenInMainTab(orig, trans);
            });
            barRow.Children.Add(btnPopout);

            // 8. Pin to Screen Icon
            _btnPinIcon = MakeDarkIconBtn(MakePinGlyph(iconFg), "贴图置顶（释放遮罩，钉在屏幕上自由工作）", delegate
            {
                if (_isOverlayMode)
                {
                    EnterPinnedMode();
                }
                else
                {
                    Topmost = !Topmost;
                    UpdatePinButtonVisual();
                    ShowToast(Topmost ? "已置顶钉在屏幕" : "已取消置顶");
                }
            });
            _btnPinIcon.Margin = new Thickness(3, 0, 0, 0);
            barRow.Children.Add(_btnPinIcon);

            // 9. Refresh / Re-translate Icon (Right-click starts a fresh screen capture)
            var btnRefresh = MakeDarkIconBtn(MakeRefreshGlyph(iconFg), "重新翻译当前区域（右键重新框选截屏）", delegate
            {
                if (_ocrBlocks != null && _ocrBlocks.Count > 0) TranslateCurrentBlocksAsync("standard");
                else StartOcrAndTranslateAsync();
            });
            btnRefresh.MouseRightButtonUp += delegate(object s, MouseButtonEventArgs e)
            {
                e.Handled = true;
                Close();
                if (_onRecapture != null) _onRecapture();
            };
            btnRefresh.Margin = new Thickness(3, 0, 0, 0);
            barRow.Children.Add(btnRefresh);

            // 10. Close Icon
            var btnClose = MakeDarkIconBtn(MakeCloseGlyph(iconFg), "关闭 (Esc)", delegate { Close(); });
            btnClose.Margin = new Thickness(3, 0, 0, 0);
            barRow.Children.Add(btnClose);

            barRow.Children.Add(MakeToolbarDivider());

            // 11. Coral-Red Action Pills: [原 ▾ 提取文本]  [总结]  [润色]  [AI翻译]
            var extractSplit = new Border
            {
                CornerRadius = new CornerRadius(4),
                Background = UiTheme.BrushHex("#F04E3E"),
                Height = 28,
                Margin = new Thickness(2, 0, 7, 0),
                VerticalAlignment = VerticalAlignment.Center
            };
            var extractRow = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };

            _extractPrefixText = new TextBlock
            {
                Text = "原",
                FontSize = 11.5,
                FontWeight = FontWeights.Medium,
                Foreground = Brushes.White,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 3, 0)
            };
            var prefixContent = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            prefixContent.Children.Add(_extractPrefixText);
            prefixContent.Children.Add(MakeChevronGlyph(UiTheme.BrushHex("#FFD8D3")));

            var btnExtractMode = MakeCoralSubBtn(prefixContent, new Thickness(7, 0, 5, 0), "切换提取 原文 / 译文", null);
            btnExtractMode.Click += delegate
            {
                var opts = new List<TranslateOptionItem>
                {
                    new TranslateOptionItem("orig", "提取原文 (OCR)"),
                    new TranslateOptionItem("trans", "提取译文")
                };
                ShowDarkOptionMenu(btnExtractMode, opts, _extractMode, delegate(string m)
                {
                    _extractMode = m;
                    _extractPrefixText.Text = m == "trans" ? "译" : "原";
                    OpenExtractTextDrawer();
                });
            };

            var splitSep = new Border
            {
                Width = 1,
                Height = 12,
                Background = UiTheme.BrushHex("#FFFFFF", 75),
                VerticalAlignment = VerticalAlignment.Center
            };

            var btnExtractMain = MakeCoralSubBtn(new TextBlock
            {
                Text = "提取文本",
                FontSize = 12,
                FontWeight = FontWeights.Medium,
                Foreground = Brushes.White,
                VerticalAlignment = VerticalAlignment.Center
            }, new Thickness(6, 0, 9, 0), "提取截图中的可编辑文本", delegate
            {
                if (_activeDrawerMode == "extract") CloseAiDrawer();
                else OpenExtractTextDrawer();
            });

            extractRow.Children.Add(btnExtractMode);
            extractRow.Children.Add(splitSep);
            extractRow.Children.Add(btnExtractMain);
            extractSplit.Child = extractRow;
            barRow.Children.Add(extractSplit);

            barRow.Children.Add(MakeCoralActionBtn("总结", "DeepSeek 智能提炼截图核心要点", delegate
            {
                if (_activeDrawerMode == "summarize") CloseAiDrawer();
                else RunAiDrawerAction("summarize", "AI 要点总结");
            }));

            barRow.Children.Add(MakeCoralActionBtn("润色", "DeepSeek 润色译文使其更地道流畅", delegate
            {
                if (_activeDrawerMode == "polish") CloseAiDrawer();
                else RunAiDrawerAction("polish", "AI 译文润色");
            }));

            var btnAiTrans = MakeCoralActionBtn("AI翻译", "使用 DeepSeek 高级推理模型重新精译", delegate
            {
                if (_ocrBlocks != null && _ocrBlocks.Count > 0)
                {
                    ShowToast("DeepSeek 高级精译中…");
                    TranslateCurrentBlocksAsync("advanced");
                }
                else
                {
                    StartOcrAndTranslateAsync();
                }
            });
            btnAiTrans.Margin = new Thickness(0);
            barRow.Children.Add(btnAiTrans);

            _toolbarHost = new Border
            {
                Height = ToolbarHeight,
                Background = UiTheme.BrushHex("#2B2D30"),
                BorderBrush = UiTheme.BrushHex("#3E4148"),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(3),
                Padding = new Thickness(10, 0, 12, 0),
                Child = barRow,
                Effect = new DropShadowEffect
                {
                    Color = Colors.Black,
                    BlurRadius = 16,
                    ShadowDepth = 4,
                    Direction = 270,
                    Opacity = 0.44
                }
            };
            _toolbarHost.MouseLeftButtonDown += delegate(object s, MouseButtonEventArgs e)
            {
                if (!_isOverlayMode && e.ButtonState == MouseButtonState.Pressed)
                {
                    try { DragMove(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.BuildFloatingToolbar", diagEx); }
                    e.Handled = true;
                }
            };
        }

        private void BuildComparePanel()
        {
            var dock = new DockPanel();
            var head = new DockPanel { Margin = new Thickness(12, 8, 8, 6) };
            DockPanel.SetDock(head, Dock.Top);

            var copyBtn = MakeDarkFlatBtn(new TextBlock
            {
                Text = "复制",
                FontSize = 11.5,
                Foreground = UiTheme.BrushHex("#F04E3E")
            }, "复制对照译文", new Thickness(7, 2, 7, 2), CopyTranslation);
            DockPanel.SetDock(copyBtn, Dock.Right);
            head.Children.Add(copyBtn);

            _compareHeadingText = new TextBlock
            {
                Text = "译文对照",
                FontSize = 11.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.BrushHex("#AEB3BC"),
                VerticalAlignment = VerticalAlignment.Center
            };
            head.Children.Add(_compareHeadingText);
            dock.Children.Add(head);

            var sep = new Border { Height = 1, Background = UiTheme.BrushHex("#393C43") };
            DockPanel.SetDock(sep, Dock.Top);
            dock.Children.Add(sep);

            _compareTextBox = new TextBox
            {
                Text = "正在翻译…",
                IsReadOnly = true,
                TextWrapping = TextWrapping.Wrap,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Foreground = UiTheme.BrushHex("#F1F5F9"),
                FontSize = 13.5,
                Padding = new Thickness(12, 8, 12, 10)
            };
            TextBlock.SetLineHeight(_compareTextBox, 21.5);
            dock.Children.Add(_compareTextBox);

            _comparePanel = new Border
            {
                Background = UiTheme.BrushHex("#25272B"),
                BorderBrush = UiTheme.BrushHex("#3E4148"),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(3),
                Child = dock,
                Visibility = Visibility.Collapsed,
                Effect = new DropShadowEffect { Color = Colors.Black, BlurRadius = 14, ShadowDepth = 3, Opacity = 0.36 }
            };
        }

        private void BuildAiDrawer()
        {
            var dock = new DockPanel();
            var head = new DockPanel { Margin = new Thickness(12, 7, 8, 6) };
            DockPanel.SetDock(head, Dock.Top);

            var rightBtns = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            DockPanel.SetDock(rightBtns, Dock.Right);

            _aiDrawerActionBtn = MakeCoralActionBtn("配置密钥", "打开 DeepSeek API 配置", delegate
            {
                string orig = _lastResult != null ? (_lastResult.OriginalText ?? "") : "";
                if (_onOpenInMainTab != null) _onOpenInMainTab(orig, "");
            });
            _aiDrawerActionBtn.Height = 23;
            _aiDrawerActionBtn.FontSize = 11;
            _aiDrawerActionBtn.Visibility = Visibility.Collapsed;
            rightBtns.Children.Add(_aiDrawerActionBtn);

            _aiDrawerCopyBtn = MakeDarkFlatBtn(new TextBlock
            {
                Text = "复制文本",
                FontSize = 11.5,
                Foreground = UiTheme.BrushHex("#E2E4E9")
            }, "复制下方内容", new Thickness(8, 2.5, 8, 2.5), delegate
            {
                if (_aiDrawerBox != null && !string.IsNullOrWhiteSpace(_aiDrawerBox.Text))
                {
                    try
                    {
                        Clipboard.SetText(_aiDrawerBox.Text);
                        ShowToast("✓ 已复制到剪贴板");
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.BuildAiDrawer", diagEx); }
                }
            });
            rightBtns.Children.Add(_aiDrawerCopyBtn);

            var closeDrawerBtn = MakeDarkIconBtn(MakeCloseGlyph(UiTheme.BrushHex("#AEB3BC")), "收起面板", CloseAiDrawer);
            closeDrawerBtn.Width = 24;
            closeDrawerBtn.Height = 24;
            rightBtns.Children.Add(closeDrawerBtn);
            head.Children.Add(rightBtns);

            _aiDrawerTitle = new TextBlock
            {
                Text = "提取文本",
                FontSize = 12,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.BrushHex("#F1F5F9"),
                VerticalAlignment = VerticalAlignment.Center
            };
            head.Children.Add(_aiDrawerTitle);
            dock.Children.Add(head);

            var sep = new Border { Height = 1, Background = UiTheme.BrushHex("#393C43") };
            DockPanel.SetDock(sep, Dock.Top);
            dock.Children.Add(sep);

            _aiDrawerBox = new TextBox
            {
                Text = "",
                IsReadOnly = true,
                TextWrapping = TextWrapping.Wrap,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Foreground = UiTheme.BrushHex("#ECEFF4"),
                FontSize = 13,
                Padding = new Thickness(12, 8, 12, 10),
                MaxHeight = 210,
                MinHeight = 68
            };
            TextBlock.SetLineHeight(_aiDrawerBox, 21.0);
            dock.Children.Add(_aiDrawerBox);

            _aiDrawer = new Border
            {
                Background = UiTheme.BrushHex("#25272B"),
                BorderBrush = UiTheme.BrushHex("#3E4148"),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(4),
                Child = dock,
                Visibility = Visibility.Collapsed,
                Effect = new DropShadowEffect { Color = Colors.Black, BlurRadius = 16, ShadowDepth = 4, Opacity = 0.42 }
            };
        }

        private static Border MakeToolbarDivider()
        {
            return new Border
            {
                Width = 1,
                Height = 15,
                Background = UiTheme.BrushHex("#484B52"),
                Margin = new Thickness(8, 0, 8, 0),
                VerticalAlignment = VerticalAlignment.Center
            };
        }

        private static Button MakeDarkFlatBtn(object content, string tip, Thickness padding, Action onClick)
        {
            var btn = new Button
            {
                Content = content,
                Padding = padding,
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Cursor = Cursors.Hand,
                ToolTip = tip,
                VerticalAlignment = VerticalAlignment.Center
            };
            var tpl = new ControlTemplate(typeof(Button));
            var bd = new FrameworkElementFactory(typeof(Border));
            bd.Name = "bd";
            bd.SetValue(Border.CornerRadiusProperty, new CornerRadius(4));
            bd.SetValue(Border.BackgroundProperty, new TemplateBindingExtension(Button.BackgroundProperty));
            bd.SetValue(Border.PaddingProperty, new TemplateBindingExtension(Button.PaddingProperty));
            var cp = new FrameworkElementFactory(typeof(ContentPresenter));
            cp.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cp.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            bd.AppendChild(cp);
            tpl.VisualTree = bd;
            var hover = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true };
            hover.Setters.Add(new Setter(Border.BackgroundProperty, UiTheme.BrushHex("#3A3D44"), "bd"));
            tpl.Triggers.Add(hover);
            btn.Template = tpl;
            if (onClick != null) btn.Click += delegate { onClick(); };
            return btn;
        }

        private static Button MakeDarkIconBtn(UIElement glyph, string tip, Action onClick)
        {
            var btn = MakeDarkFlatBtn(glyph, tip, new Thickness(0), onClick);
            btn.Width = 28;
            btn.Height = 28;
            return btn;
        }

        private static Button MakeCoralActionBtn(string label, string tip, Action onClick)
        {
            var btn = new Button
            {
                Content = label,
                Height = 28,
                Padding = new Thickness(11, 0, 11, 0),
                Margin = new Thickness(0, 0, 7, 0),
                Background = UiTheme.BrushHex("#F04E3E"),
                Foreground = Brushes.White,
                BorderThickness = new Thickness(0),
                FontSize = 12,
                FontWeight = FontWeights.Medium,
                Cursor = Cursors.Hand,
                ToolTip = tip,
                VerticalAlignment = VerticalAlignment.Center
            };
            var tpl = new ControlTemplate(typeof(Button));
            var bd = new FrameworkElementFactory(typeof(Border));
            bd.Name = "bd";
            bd.SetValue(Border.CornerRadiusProperty, new CornerRadius(4));
            bd.SetValue(Border.BackgroundProperty, new TemplateBindingExtension(Button.BackgroundProperty));
            bd.SetValue(Border.PaddingProperty, new TemplateBindingExtension(Button.PaddingProperty));
            var cp = new FrameworkElementFactory(typeof(ContentPresenter));
            cp.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cp.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            bd.AppendChild(cp);
            tpl.VisualTree = bd;
            var hover = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true };
            hover.Setters.Add(new Setter(Border.BackgroundProperty, UiTheme.BrushHex("#FF5E4E"), "bd"));
            tpl.Triggers.Add(hover);
            btn.Template = tpl;
            if (onClick != null) btn.Click += delegate { onClick(); };
            return btn;
        }

        private static Button MakeCoralSubBtn(object content, Thickness pad, string tip, Action onClick)
        {
            var btn = new Button
            {
                Content = content,
                Height = 28,
                Padding = pad,
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Cursor = Cursors.Hand,
                ToolTip = tip,
                VerticalAlignment = VerticalAlignment.Center
            };
            var tpl = new ControlTemplate(typeof(Button));
            var bd = new FrameworkElementFactory(typeof(Border));
            bd.Name = "bd";
            bd.SetValue(Border.CornerRadiusProperty, new CornerRadius(4));
            bd.SetValue(Border.BackgroundProperty, new TemplateBindingExtension(Button.BackgroundProperty));
            bd.SetValue(Border.PaddingProperty, new TemplateBindingExtension(Button.PaddingProperty));
            var cp = new FrameworkElementFactory(typeof(ContentPresenter));
            cp.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cp.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            bd.AppendChild(cp);
            tpl.VisualTree = bd;
            var hover = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true };
            hover.Setters.Add(new Setter(Border.BackgroundProperty, UiTheme.BrushHex("#FFFFFF", 28), "bd"));
            tpl.Triggers.Add(hover);
            btn.Template = tpl;
            if (onClick != null) btn.Click += delegate { onClick(); };
            return btn;
        }
    }
}