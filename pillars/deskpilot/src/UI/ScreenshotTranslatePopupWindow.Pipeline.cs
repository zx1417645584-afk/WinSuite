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
        // =========================================================================
        // Visual State Synchronization
        // =========================================================================

        private void UpdateLanguageLabels()
        {
            if (_srcLangText != null)
            {
                if (_isBusy && _lastResult == null)
                {
                    _srcLangText.Text = "识别中…";
                }
                else if (_sourceLang == "auto")
                {
                    string det = (_lastResult != null && !string.IsNullOrEmpty(_lastResult.DetectedLang))
                        ? _lastResult.DetectedLang
                        : "";
                    _srcLangText.Text = !string.IsNullOrEmpty(det)
                        ? ("检测到" + DeepSeekTranslateService.GetCompactLanguageLabel(det, false))
                        : "自动检测";
                }
                else
                {
                    _srcLangText.Text = DeepSeekTranslateService.GetCompactLanguageLabel(_sourceLang, false);
                }
            }

            if (_dstLangText != null)
            {
                _dstLangText.Text = DeepSeekTranslateService.GetCompactLanguageLabel(_targetLang, true);
            }
        }

        private void UpdateCompareToggleVisual()
        {
            if (_compareTrack == null || _compareKnob == null) return;
            if (_compareEnabled)
            {
                _compareTrack.Background = UiTheme.BrushHex("#F04E3E");
                _compareTrack.BorderBrush = UiTheme.BrushHex("#F04E3E");
                _compareKnob.Fill = Brushes.White;
                _compareKnob.Stroke = Brushes.White;
                _compareKnob.HorizontalAlignment = HorizontalAlignment.Right;
            }
            else
            {
                _compareTrack.Background = Brushes.Transparent;
                _compareTrack.BorderBrush = UiTheme.BrushHex("#7E838D");
                _compareKnob.Fill = Brushes.Transparent;
                _compareKnob.Stroke = UiTheme.BrushHex("#B8BCC4");
                _compareKnob.HorizontalAlignment = HorizontalAlignment.Left;
            }
        }

        private void UpdateOverlayToggleVisual()
        {
            if (_btnOverlayToggle == null) return;
            bool overlayActive = !_compareEnabled && _showOverlayImage;
            _btnOverlayToggle.Content = MakeOverlayToggleGlyph(
                overlayActive ? Brushes.White : UiTheme.BrushHex("#8E939E"),
                overlayActive);
            _btnOverlayToggle.ToolTip = overlayActive ? "当前显示译图（点击切换查看原图）" : "当前显示原图（点击切回译图）";
        }

        private void UpdatePinButtonVisual()
        {
            if (_btnPinIcon == null) return;
            bool activePin = _isPinned && Topmost;
            _btnPinIcon.Content = MakePinGlyph(activePin ? UiTheme.BrushHex("#F04E3E") : UiTheme.BrushHex("#D4D7DD"));
            _btnPinIcon.ToolTip = _isOverlayMode
                ? "贴图置顶（释放全屏遮罩，将翻译钉在屏幕上）"
                : (Topmost ? "已置顶钉在屏幕（点击取消置顶）" : "点击重新置顶");
        }

        private void RefreshDisplayedImage()
        {
            if (_selImage == null) return;
            bool wantOverlay = !_compareEnabled && _showOverlayImage && _overlaySource != null;
            _selImage.Source = wantOverlay ? _overlaySource : _originalSource;
            _selImage.Opacity = 1.0;
        }

        private void RefreshComparePanelContent()
        {
            if (_compareTextBox == null) return;
            if (_lastResult == null)
            {
                _compareTextBox.Text = _isBusy ? "正在识别并翻译…" : "";
                return;
            }
            if (!_lastResult.Success)
            {
                _compareTextBox.Text = string.IsNullOrEmpty(_lastResult.Error) ? "翻译未完成" : _lastResult.Error;
                return;
            }
            _compareTextBox.Text = _lastResult.TranslatedText ?? "";
            if (_compareHeadingText != null)
            {
                string dst = DeepSeekTranslateService.GetCompactLanguageLabel(_lastResult.EffectiveTargetLang, true);
                _compareHeadingText.Text = string.Format("译文对照 · {0}", dst);
            }
        }

        private void SetBusyVisual(bool busy)
        {
            _isBusy = busy;
            if (_loadingBar != null)
                _loadingBar.Visibility = busy ? Visibility.Visible : Visibility.Collapsed;
            UpdateLanguageLabels();
        }

        private void ShowToast(string message)
        {
            if (_toastPill == null || _toastText == null) return;
            _toastText.Text = message ?? "";
            _toastPill.Visibility = Visibility.Visible;
            ReflowLayout();

            if (_toastTimer == null)
            {
                _toastTimer = new System.Windows.Threading.DispatcherTimer { Interval = TimeSpan.FromSeconds(1.8) };
                _toastTimer.Tick += delegate
                {
                    _toastTimer.Stop();
                    if (_toastPill != null) _toastPill.Visibility = Visibility.Collapsed;
                };
            }
            _toastTimer.Stop();
            _toastTimer.Start();
        }

        private void SaveTranslateLangConfig()
        {
            if (_engine != null && _engine.Config != null && _engine.Config.Translate != null)
            {
                _engine.Config.Translate.SourceLang = _sourceLang;
                _engine.Config.Translate.TargetLang = _targetLang;
                _engine.SaveConfig();
            }
        }

        private void SwapLanguagesAndRetranslate()
        {
            string prevSrc = _sourceLang;
            string prevDst = _targetLang;
            if (prevSrc == "auto")
            {
                string detected = (_lastResult != null && !string.IsNullOrEmpty(_lastResult.DetectedLang))
                    ? _lastResult.DetectedLang
                    : "";
                if (!string.IsNullOrEmpty(detected) && !string.Equals(detected, prevDst, StringComparison.OrdinalIgnoreCase))
                {
                    _sourceLang = "auto";
                    _targetLang = detected;
                }
                else
                {
                    _targetLang = (prevDst == "zh") ? "en" : "zh";
                }
            }
            else if (prevDst == "auto")
            {
                _sourceLang = "auto";
                _targetLang = (prevSrc == "zh") ? "en" : "zh";
            }
            else
            {
                _sourceLang = prevDst;
                _targetLang = prevSrc;
            }

            SaveTranslateLangConfig();
            UpdateLanguageLabels();
            if (_ocrBlocks != null && _ocrBlocks.Count > 0) TranslateCurrentBlocksAsync("standard");
            else StartOcrAndTranslateAsync();
        }

        // =========================================================================
        // OCR + DeepSeek Translation Pipeline
        // =========================================================================

        private void CancelInFlight()
        {
            if (_cts != null)
            {
                try { _cts.Cancel(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.CancelInFlight", diagEx); }
                try { _cts.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.CancelInFlight", diagEx); }
                _cts = null;
            }
        }

        private void StartOcrAndTranslateAsync()
        {
            StartOcrAndTranslateInternalAsync().SafeFireAndForget("ScreenshotTranslatePopupWindow.StartOcrAndTranslateAsync");
        }

        private async Task StartOcrAndTranslateInternalAsync()
        {
            CancelInFlight();
            _cts = new CancellationTokenSource();
            var ct = _cts.Token;

            SetBusyVisual(true);
            var swOcr = Stopwatch.StartNew();

            Bitmap bmpCopy = null;
            try { if (_capturedBitmap != null) bmpCopy = (Bitmap)_capturedBitmap.Clone(); }
            catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.StartOcrAndTranslateAsync", diagEx); }

            if (bmpCopy == null)
            {
                SetBusyVisual(false);
                return;
            }

            OcrRecognitionResult ocrRes;
            try
            {
                ocrRes = await WindowsOcrService.RecognizeBitmapAsync(bmpCopy, _sourceLang, ct);
            }
            finally
            {
                try { bmpCopy.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.StartOcrAndTranslateAsync", diagEx); }
            }

            swOcr.Stop();
            if (ct.IsCancellationRequested) return;

            if (!ocrRes.Success || ocrRes.Blocks.Count == 0)
            {
                _ocrBlocks = new List<OcrTextBlock>();
                _lastResult = new ScreenshotTranslateResult
                {
                    Success = false,
                    Error = string.IsNullOrEmpty(ocrRes.Error) ? "框选区域内未识别到文字，可拖动红框四角调整范围。" : ocrRes.Error,
                    OcrMs = swOcr.ElapsedMilliseconds
                };
                SetBusyVisual(false);
                RefreshDisplayedImage();
                RefreshComparePanelContent();
                ShowErrorInDrawer(_lastResult.Error, false);
                return;
            }

            _ocrBlocks = ocrRes.Blocks;
            _lastResult = new ScreenshotTranslateResult
            {
                Success = false,
                OriginalText = ocrRes.RawText,
                Blocks = _ocrBlocks,
                OcrMs = swOcr.ElapsedMilliseconds
            };

            var tCfg = (_engine != null && _engine.Config != null && _engine.Config.Translate != null)
                ? _engine.Config.Translate
                : new TranslateConfig();

            await TranslateCurrentBlocksInternalAsync(swOcr.ElapsedMilliseconds, tCfg.ModelTier, ct);
        }

        private void TranslateCurrentBlocksAsync(string modelTierOverride)
        {
            TranslateCurrentBlocksEntryAsync(modelTierOverride).SafeFireAndForget("ScreenshotTranslatePopupWindow.TranslateCurrentBlocksAsync");
        }

        private async Task TranslateCurrentBlocksEntryAsync(string modelTierOverride)
        {
            CancelInFlight();
            _cts = new CancellationTokenSource();
            await TranslateCurrentBlocksInternalAsync(0, modelTierOverride, _cts.Token);
        }

        private async Task TranslateCurrentBlocksInternalAsync(long ocrMs, string modelTier, CancellationToken ct)
        {
            var ai = _engine != null ? _engine.GetAiConfigSnapshot() : new AiConfig();
            var tCfg = (_engine != null && _engine.Config != null && _engine.Config.Translate != null)
                ? _engine.Config.Translate
                : new TranslateConfig();

            string effectiveTier = string.IsNullOrEmpty(modelTier) ? tCfg.ModelTier : modelTier;
            SetBusyVisual(true);

            var res = await DeepSeekTranslateService.TranslateOcrBlocksAsync(
                ai,
                _ocrBlocks,
                _sourceLang,
                _targetLang,
                tCfg.Scene,
                effectiveTier,
                ct);

            if (ct.IsCancellationRequested) return;
            res.OcrMs = ocrMs;
            _lastResult = res;

            if (!res.Success)
            {
                SetBusyVisual(false);
                RefreshDisplayedImage();
                RefreshComparePanelContent();
                bool isKeyErr = !string.IsNullOrEmpty(res.Error) && res.Error.IndexOf("API Key", StringComparison.OrdinalIgnoreCase) >= 0;
                ShowErrorInDrawer(res.Error, isKeyErr);
                return;
            }

            Bitmap overlayBmp = null;
            try
            {
                Bitmap srcClone = _capturedBitmap != null ? (Bitmap)_capturedBitmap.Clone() : null;
                if (srcClone != null)
                {
                    overlayBmp = await Task.Run(delegate
                    {
                        try { return RenderTranslatedOverlayBitmap(srcClone, res.Blocks); }
                        finally { srcClone.Dispose(); }
                    });
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.TranslateCurrentBlocksInternalAsync", diagEx); }

            if (ct.IsCancellationRequested)
            {
                if (overlayBmp != null) try { overlayBmp.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.TranslateCurrentBlocksInternalAsync", diagEx); }
                return;
            }

            if (overlayBmp != null)
            {
                _overlaySource = ScreenshotCaptureOverlayWindow.CreateFrozenBitmapSource(overlayBmp);
                try { overlayBmp.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.TranslateCurrentBlocksInternalAsync", diagEx); }
            }

            if (!string.IsNullOrEmpty(res.EffectiveTargetLang) && _targetLang != "auto" && _targetLang != res.EffectiveTargetLang)
            {
                _targetLang = res.EffectiveTargetLang;
            }

            SetBusyVisual(false);
            RefreshDisplayedImage();
            RefreshComparePanelContent();
            if (_activeDrawerMode == "extract") OpenExtractTextDrawer();
            else if (_activeDrawerMode == "error") CloseAiDrawer();
            else ReflowLayout();

            if (_onHistoryAdded != null && !string.IsNullOrWhiteSpace(res.TranslatedText))
            {
                _onHistoryAdded(new TranslateHistoryItem
                {
                    Id = Guid.NewGuid().ToString("N").Substring(0, 8),
                    Timestamp = DateTime.Now.ToString("HH:mm:ss"),
                    Mode = "screenshot",
                    SourceLang = string.IsNullOrEmpty(res.DetectedLang) ? _sourceLang : res.DetectedLang,
                    TargetLang = res.EffectiveTargetLang,
                    Scene = tCfg.Scene,
                    ModelTier = effectiveTier,
                    SourceText = res.OriginalText,
                    TranslatedText = res.TranslatedText
                });
            }
        }

        // =========================================================================
        // Copy, Extract Text & DeepSeek AI Drawer (总结 / 润色)
        // =========================================================================

        private void CopyTranslation()
        {
            if (_lastResult == null || string.IsNullOrWhiteSpace(_lastResult.TranslatedText))
            {
                ShowToast("暂无可复制的译文");
                return;
            }
            try
            {
                Clipboard.SetText(_lastResult.TranslatedText);
                if (_btnCopyIcon != null)
                {
                    _btnCopyIcon.Content = MakeCheckGlyph(UiTheme.BrushHex("#22C55E"));
                    var reset = new System.Windows.Threading.DispatcherTimer { Interval = TimeSpan.FromSeconds(1.4) };
                    reset.Tick += delegate
                    {
                        reset.Stop();
                        if (_btnCopyIcon != null) _btnCopyIcon.Content = MakeCopyGlyph(UiTheme.BrushHex("#D4D7DD"));
                    };
                    reset.Start();
                }
                ShowToast("✓ 已复制译文");
            }
            catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.CopyTranslation", diagEx); }
        }

        private void CancelAiDrawer()
        {
            if (_aiDrawerCts != null)
            {
                try { _aiDrawerCts.Cancel(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.CancelAiDrawer", diagEx); }
                try { _aiDrawerCts.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.CancelAiDrawer", diagEx); }
                _aiDrawerCts = null;
            }
        }

        private void CloseAiDrawer()
        {
            CancelAiDrawer();
            _activeDrawerMode = "";
            if (_aiDrawer != null) _aiDrawer.Visibility = Visibility.Collapsed;
            ReflowLayout();
        }

        private void ShowErrorInDrawer(string errorText, bool showConfigBtn)
        {
            CancelAiDrawer();
            _activeDrawerMode = "error";
            _aiDrawerTitle.Text = "提示";
            _aiDrawerBox.Text = errorText ?? "识别或翻译失败";
            _aiDrawerActionBtn.Visibility = showConfigBtn ? Visibility.Visible : Visibility.Collapsed;
            _aiDrawerCopyBtn.Visibility = Visibility.Collapsed;
            ReflowLayout();
        }

        private void OpenExtractTextDrawer()
        {
            CancelAiDrawer();
            _activeDrawerMode = "extract";
            bool isTrans = _extractMode == "trans";
            _aiDrawerTitle.Text = isTrans ? "提取译文" : "提取原文 (OCR)";
            _aiDrawerActionBtn.Visibility = Visibility.Collapsed;
            _aiDrawerCopyBtn.Visibility = Visibility.Visible;

            if (_lastResult == null)
            {
                _aiDrawerBox.Text = _isBusy ? "正在识别文字…" : "暂无提取内容";
            }
            else
            {
                string txt = isTrans
                    ? (_lastResult.TranslatedText ?? "")
                    : (_lastResult.OriginalText ?? "");
                _aiDrawerBox.Text = string.IsNullOrWhiteSpace(txt) ? "（暂无内容）" : txt;
            }
            ReflowLayout();
        }

        private void RunAiDrawerAction(string actionType, string title)
        {
            RunAiDrawerActionInternalAsync(actionType, title).SafeFireAndForget("ScreenshotTranslatePopupWindow.RunAiDrawerAction");
        }

        private async Task RunAiDrawerActionInternalAsync(string actionType, string title)
        {
            if (_lastResult == null || (string.IsNullOrWhiteSpace(_lastResult.OriginalText) && string.IsNullOrWhiteSpace(_lastResult.TranslatedText)))
            {
                ShowToast("请等待文字识别完成");
                return;
            }

            CancelAiDrawer();
            _aiDrawerCts = new CancellationTokenSource();
            var ct = _aiDrawerCts.Token;

            _activeDrawerMode = actionType;
            _aiDrawerTitle.Text = title + " · DeepSeek 生成中…";
            _aiDrawerActionBtn.Visibility = Visibility.Collapsed;
            _aiDrawerCopyBtn.Visibility = Visibility.Visible;
            _aiDrawerBox.Text = "";
            ReflowLayout();

            var ai = _engine != null ? _engine.GetAiConfigSnapshot() : new AiConfig();
            var acc = new StringBuilder();

            var res = await DeepSeekTranslateService.RunQuickAiActionAsync(
                ai,
                _lastResult.OriginalText,
                _lastResult.TranslatedText,
                actionType,
                _targetLang,
                delegate(string delta)
                {
                    acc.Append(delta);
                    string snapshot = acc.ToString();
                    Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (!ct.IsCancellationRequested && _aiDrawerBox != null)
                        {
                            _aiDrawerBox.Text = snapshot;
                            _aiDrawerBox.ScrollToEnd();
                        }
                    }));
                },
                ct);

            if (ct.IsCancellationRequested) return;

            if (!res.Success)
            {
                _aiDrawerTitle.Text = title + "失败";
                _aiDrawerBox.Text = res.Error ?? "请求失败";
                bool isKeyErr = !string.IsNullOrEmpty(res.Error) && res.Error.IndexOf("API Key", StringComparison.OrdinalIgnoreCase) >= 0;
                _aiDrawerActionBtn.Visibility = isKeyErr ? Visibility.Visible : Visibility.Collapsed;
            }
            else
            {
                _aiDrawerTitle.Text = title;
                _aiDrawerBox.Text = res.TranslatedText ?? acc.ToString();
            }
            ReflowLayout();
        }
    }
}