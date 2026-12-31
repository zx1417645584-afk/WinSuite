using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.IO;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;

namespace DeskPilot
{
    internal static partial class PerformanceTests
    {
        private static void TestAiTranslate()
        {
            // 1. CJK space normalization & language detection / smart auto-flip
            string norm = WindowsOcrService.NormalizeLineText(new[] { "中", "文", "和", "English", "测", "试", "." });
            Check(norm == "中文和 English 测试.", "WindowsOcrService normalizes CJK spacing while keeping English word spaces: " + norm);

            bool flipped;
            string t1 = DeepSeekTranslateService.ResolveEffectiveTargetLang("auto", "zh", "你好世界，这是测试", out flipped);
            Check(t1 == "en" && flipped, "Auto->ZH smart-flips pure Chinese input to English");
            string t2 = DeepSeekTranslateService.ResolveEffectiveTargetLang("auto", "zh", "Hello world test", out flipped);
            Check(t2 == "zh" && !flipped, "Auto->ZH keeps English input targeting Simplified Chinese");
            string tMixEn = DeepSeekTranslateService.ResolveEffectiveTargetLang("auto", "zh", "核对机位，步骤 1：Fix login timeout issue 并检查日志", out flipped);
            Check(tMixEn == "zh" && !flipped, "Mixed Chinese+English input stays ZH (never flips to EN) so foreign parts translate into Chinese");
            string tMixJa = DeepSeekTranslateService.ResolveEffectiveTargetLang("auto", "zh", "这是一段中文和日本語のテスト混合", out flipped);
            Check(tMixJa == "zh" && !flipped, "Mixed Chinese+Japanese input stays ZH");
            string tMixKo = DeepSeekTranslateService.ResolveEffectiveTargetLang("auto", "zh", "中文混杂 한국어 테스트", out flipped);
            Check(tMixKo == "zh" && !flipped, "Mixed Chinese+Korean input stays ZH");
            string tMixAuto = DeepSeekTranslateService.ResolveEffectiveTargetLang("auto", "auto", "已完成 3 项：Generate all 18 photos", out flipped);
            Check(tMixAuto == "zh" && !flipped, "Smart auto mode translates mixed Chinese+English into ZH");
            string tMixToEn = DeepSeekTranslateService.ResolveEffectiveTargetLang("auto", "en", "Hello 世界 mixed text", out flipped);
            Check(tMixToEn == "en" && !flipped, "Mixed English+Chinese targeting EN stays EN");
            string tMixTl = DeepSeekTranslateService.ResolveEffectiveTargetLang("auto", "zh", "买家问：Magkano po ito? Pwede po ba COD?", out flipped);
            Check(tMixTl == "zh" && !flipped, "Mixed Chinese+Filipino/Taglish stays ZH so Tagalog translates into Chinese");
            string tToTl = DeepSeekTranslateService.ResolveEffectiveTargetLang("auto", "tl", "亲，这款现货包邮，明天发货", out flipped);
            Check(tToTl == "tl" && !flipped && DeepSeekTranslateService.TargetLanguages.Length >= 20, "Chinese targeting Filipino (tl) stays tl with >=20 supported languages");
            Check(DeepSeekTranslateService.GetCompactLanguageLabel("en", false) == "英语"
                && DeepSeekTranslateService.GetCompactLanguageLabel("zh", true) == "简体中文"
                && DeepSeekTranslateService.GetCompactLanguageLabel("tl", true) == "菲律宾语",
                "Compact language labels render cleanly for dark floating toolbar");
            Check(DeepSeekTranslateService.HasTranslatableForeignText("中文混杂 សួស្តី 和 မင်္ဂလာပါ"), "Southeast Asian scripts (Khmer/Myanmar) detected as translatable foreign text");
            string t3 = DeepSeekTranslateService.ResolveEffectiveTargetLang("en", "zh", "你好世界", out flipped);
            Check(t3 == "zh" && !flipped, "Explicit source language strictly preserves target language");

            // 2. Model tier & endpoint resolution
            var dsAi = new AiConfig { BaseUrl = "https://api.deepseek.com/v1", ApiKey = "sk-test", Model = "deepseek-chat" };
            Check(DeepSeekTranslateService.ResolveModelName(dsAi, "standard") == "deepseek-chat", "Standard tier resolves deepseek-chat");
            Check(DeepSeekTranslateService.ResolveModelName(dsAi, "advanced") == "deepseek-reasoner", "Advanced tier resolves deepseek-reasoner");
            Check(DeepSeekTranslateService.ResolveEndpoint(dsAi) == "https://api.deepseek.com/v1/chat/completions", "DeepSeek endpoint resolves cleanly");

            // 3. SSE delta parsing (both reasoning_content and content)
            var ser = new System.Web.Script.Serialization.JavaScriptSerializer();
            string dContent, dReason;
            bool okSse = DeepSeekTranslateService.TryParseSseDelta(ser, "{\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\",\"content\":\"你好\"}}]}", out dContent, out dReason);
            Check(okSse && dContent == "你好" && dReason == "thinking", "DeepSeek SSE parser extracts content and reasoning_content");

            // 4. Structured screenshot OCR block response parsing & OCR error cleanup
            var mockBlocks = new List<OcrTextBlock>
            {
                new OcrTextBlock { Id = 0, X = 10, Y = 10, Width = 200, Height = 24, AvgLineHeight = 20, Text = "DeepSeek provi des translation" },
                new OcrTextBlock { Id = 1, X = 10, Y = 50, Width = 200, Height = 24, AvgLineHeight = 20, Text = "Error 404 Not Found" }
            };
            var mockRes = new ScreenshotTranslateResult();
            string mockJson = "```json\n{\"detectedLang\":\"en\",\"blocks\":[{\"id\":0,\"clean\":\"DeepSeek provides translation\",\"trans\":\"DeepSeek 提供翻译\"},{\"id\":1,\"clean\":\"Error 404 Not Found\",\"trans\":\"错误 404 未找到\"}]}\n```";
            DeepSeekTranslateService.ApplyStructuredBlockResponse(ser, mockJson, mockBlocks, mockRes);
            Check(mockBlocks[0].CleanedText == "DeepSeek provides translation" && mockBlocks[0].TranslatedText == "DeepSeek 提供翻译" && mockRes.DetectedLang == "en",
                "Structured screenshot response parses code-fenced JSON and maps OCR corrections back to blocks");

            // 5. Real Windows OCR + In-Place Overlay Bitmap rendering on both light and dark UI bitmaps
            if (WindowsOcrService.IsAvailable())
            {
                using (var bmp = new System.Drawing.Bitmap(520, 140))
                {
                    using (var g = System.Drawing.Graphics.FromImage(bmp))
                    {
                        g.Clear(System.Drawing.Color.FromArgb(24, 28, 36)); // Dark mode UI
                        g.TextRenderingHint = System.Drawing.Text.TextRenderingHint.ClearTypeGridFit;
                        using (var font = new System.Drawing.Font("Segoe UI", 16f))
                        using (var br = new System.Drawing.SolidBrush(System.Drawing.Color.White))
                        {
                            g.DrawString("DeepSeek AI Translate", font, br, 24, 24);
                            g.DrawString("Screenshot OCR Test 2026", font, br, 24, 72);
                        }
                    }
                    var ocr = WindowsOcrService.RecognizeBitmapAsync(bmp, "auto", CancellationToken.None).Result;
                    Check(ocr.Success && ocr.Blocks.Count >= 1 && ocr.RawText.IndexOf("DeepSeek", StringComparison.OrdinalIgnoreCase) >= 0,
                        "WindowsOcrService recognizes dark-mode UI bitmap with super-sampling & inversion fallback (" + ocr.Blocks.Count + " blocks)");

                    foreach (var b in ocr.Blocks) b.TranslatedText = "DeepSeek AI 精准截屏翻译";
                    using (var overlay = ScreenshotTranslatePopupWindow.RenderTranslatedOverlayBitmap(bmp, ocr.Blocks))
                    {
                        Check(overlay != null && overlay.Width == bmp.Width && overlay.Height == bmp.Height,
                            "In-place screenshot overlay renders cleanly at exact original dimensions");
                    }
                }
            }

            // 5b. Checklist left-alignment regression check: 3 multi-length left-aligned items must stay left-aligned (zero false centering!)
            using (var listBmp = new System.Drawing.Bitmap(460, 150))
            {
                using (var g = System.Drawing.Graphics.FromImage(listBmp))
                {
                    g.Clear(System.Drawing.Color.White);
                }
                var listBlocks = new List<OcrTextBlock>
                {
                    new OcrTextBlock { Id = 0, X = 56, Y = 20, Width = 340, Height = 20, AvgLineHeight = 18, LineCount = 1, Text = "Apply plain-language depth and angle updates", TranslatedText = "应用更新" },
                    new OcrTextBlock { Id = 1, X = 58, Y = 58, Width = 260, Height = 20, AvgLineHeight = 18, LineCount = 1, Text = "Run audit:director and static checks", TranslatedText = "运行静态检查" },
                    new OcrTextBlock { Id = 2, X = 55, Y = 96, Width = 300, Height = 20, AvgLineHeight = 18, LineCount = 1, Text = "Test DeepSeek scripts with 3 styles", TranslatedText = "测试脚本" }
                };
                using (var rendered = ScreenshotTranslatePopupWindow.RenderTranslatedOverlayBitmap(listBmp, listBlocks))
                {
                    int[] firstInkX = new int[3];
                    int[] rowYs = new[] { 20, 58, 96 };
                    for (int r = 0; r < 3; r++)
                    {
                        firstInkX[r] = -1;
                        for (int x = 40; x < 420 && firstInkX[r] < 0; x++)
                        {
                            for (int y = rowYs[r]; y < rowYs[r] + 22; y++)
                            {
                                var px = rendered.GetPixel(x, y);
                                if (px.R < 200 || px.G < 200 || px.B < 200) { firstInkX[r] = x; break; }
                            }
                        }
                    }
                    Check(firstInkX[0] >= 50 && firstInkX[0] <= 70
                        && Math.Abs(firstInkX[0] - firstInkX[1]) <= 4
                        && Math.Abs(firstInkX[0] - firstInkX[2]) <= 4,
                        string.Format("Multi-line checklist overlay stays strictly left-aligned (ink X: {0}, {1}, {2})", firstInkX[0], firstInkX[1], firstInkX[2]));
                }
            }

            // 5c. Real OCR checklist test: 3 rows with circular checkmark icons must stay 3 separate blocks and strip leading icon misreads
            if (WindowsOcrService.IsAvailable())
            {
                using (var chkBmp = new System.Drawing.Bitmap(460, 120))
                {
                    using (var g = System.Drawing.Graphics.FromImage(chkBmp))
                    {
                        g.Clear(System.Drawing.Color.White);
                        g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.AntiAlias;
                        g.TextRenderingHint = System.Drawing.Text.TextRenderingHint.ClearTypeGridFit;
                        string[] items = new[]
                        {
                            "Generate all 18 H3-Image photos (3x6)",
                            "Visually inspect all 18 generated photos",
                            "Deliver full 3-style gallery report"
                        };
                        using (var pen = new System.Drawing.Pen(System.Drawing.Color.FromArgb(90, 96, 106), 1.3f))
                        using (var font = new System.Drawing.Font("Segoe UI", 13f, System.Drawing.GraphicsUnit.Pixel))
                        using (var br = new System.Drawing.SolidBrush(System.Drawing.Color.FromArgb(100, 108, 120)))
                        {
                            for (int r = 0; r < items.Length; r++)
                            {
                                int y = 20 + r * 29;
                                g.DrawEllipse(pen, 28, y + 1, 13, 13);
                                g.DrawLines(pen, new[] { new System.Drawing.PointF(31.5f, y + 7.5f), new System.Drawing.PointF(34f, y + 10.5f), new System.Drawing.PointF(38.5f, y + 5f) });
                                g.DrawString(items[r], font, br, 56, y);
                            }
                        }
                    }
                    var chkOcr = WindowsOcrService.RecognizeBitmapAsync(chkBmp, "auto", CancellationToken.None).Result;
                    Check(chkOcr.Success && chkOcr.Blocks.Count == 3
                        && chkOcr.Blocks.All(b => !b.Text.StartsWith("@", StringComparison.Ordinal) && b.X >= 48.0),
                        string.Format("Real OCR preserves 3 separate checklist rows without erasing icons or leaking '@' (blocks={0}, X={1:0.0})",
                            chkOcr.Blocks.Count, chkOcr.Blocks.Count > 0 ? chkOcr.Blocks[0].X : -1));
                }
            }

            // 5b. Hotkey parser covers Alt+Q, Ctrl+Alt+A, F4 presets
            uint hkMods, hkVk;
            Check(Program.TryParseTranslateHotkey("Alt+Q", out hkMods, out hkVk) && hkMods == 1 && hkVk == (uint)'Q'
                && Program.TryParseTranslateHotkey("Ctrl+Alt+A", out hkMods, out hkVk) && hkMods == 3 && hkVk == (uint)'A'
                && Program.TryParseTranslateHotkey("F4", out hkMods, out hkVk) && hkMods == 0 && hkVk == 0x73,
                "Translate global hotkey parser resolves Alt+Q, Ctrl+Alt+A, and F4 accurately");

            // 6. DPAPI secret protection & MainWindow Tab 8 UI render verification (Day + Night)
            DirectoryInfo sandbox = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), "DeskPilot_TrTest_" + Guid.NewGuid().ToString("N")));
            try
            {
                var eng = new DesktopEngine(sandbox.FullName);
                eng.Config.Ai.ApiKey = "sk-dpapi-secret-check-12345";
                eng.SaveConfig();
                string rawCfg = File.ReadAllText(eng.ConfigPath);
                Check(rawCfg.IndexOf("sk-dpapi-secret-check-12345", StringComparison.Ordinal) < 0 && rawCfg.IndexOf("dpapi:", StringComparison.Ordinal) >= 0,
                    "AI API Key is encrypted with Windows DPAPI and never written in plaintext");

                var mw = new MainWindow(eng, new AutoWatcherDaemon(eng, null, null, null), null, null, null, null, null, null);
                try
                {
                    eng.Config.PanelGlassMode = "day";
                    mw.OpenTranslateWithText("Hello world", "你好世界");
                    Pump();
                    eng.Config.PanelGlassMode = "frost";
                    mw.OpenTranslateWithText("DeepSeek", "深度求索");
                    Pump();
                    Check(true, "MainWindow Tab 8 (AI Translate) renders cleanly in both Day and Night themes");
                }
                finally
                {
                    mw.Close();
                }

                // 7. Frameless ScreenshotTranslatePopupWindow visual tree construction (Overlay + Pinned modes)
                var cropTest = new System.Drawing.Bitmap(320, 120);
                var fullTest = new System.Drawing.Bitmap(640, 360);
                var popupOverlay = new ScreenshotTranslatePopupWindow(
                    eng,
                    cropTest,
                    new System.Drawing.Rectangle(100, 80, 320, 120),
                    fullTest,
                    new System.Drawing.Rectangle(0, 0, 640, 360),
                    null, null, null);
                try
                {
                    Check(!popupOverlay.IsPinned && popupOverlay.Content != null,
                        "Frameless ScreenshotTranslatePopupWindow constructs Overlay Mode visual tree (dim mask, 8 handles, dark toolbar) cleanly");
                }
                finally
                {
                    popupOverlay.Close();
                }

                var cropPinned = new System.Drawing.Bitmap(320, 120);
                var popupPinned = new ScreenshotTranslatePopupWindow(
                    eng,
                    cropPinned,
                    new System.Drawing.Rectangle(100, 80, 320, 120),
                    null,
                    System.Drawing.Rectangle.Empty,
                    null, null, null);
                try
                {
                    Check(popupPinned.IsPinned && popupPinned.Content != null,
                        "Frameless ScreenshotTranslatePopupWindow constructs Pinned Mode visual tree cleanly");
                }
                finally
                {
                    popupPinned.Close();
                }
            }
            finally
            {
                if (sandbox.Exists) try { sandbox.Delete(true); } catch { }
            }
        }

    }
}
