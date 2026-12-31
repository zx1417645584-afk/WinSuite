using System;
using System.Collections;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using Windows.Globalization;
using Windows.Graphics.Imaging;
using Windows.Media.Ocr;
using Windows.Storage.Streams;

namespace DeskPilot
{
    public class OcrTextBlock
    {
        public int Id { get; set; }
        public double X { get; set; }
        public double Y { get; set; }
        public double Width { get; set; }
        public double Height { get; set; }
        public double AvgLineHeight { get; set; }
        public int LineCount { get; set; }
        public string Text { get; set; }
        public string CleanedText { get; set; }
        public string TranslatedText { get; set; }
    }

    public class OcrRecognitionResult
    {
        public bool Success { get; set; }
        public string Error { get; set; }
        public string LanguageUsed { get; set; }
        public string RawText { get; set; }
        public List<OcrTextBlock> Blocks { get; set; }

        public OcrRecognitionResult()
        {
            Blocks = new List<OcrTextBlock>();
        }
    }

    /// <summary>
    /// Native .NET 8 CsWinRT Windows 10/11 OCR engine (zero reflection overhead)
    /// with adaptive super-sampling, edge padding, dark-UI inversion fallback,
    /// CJK spacing normalization, and spatial paragraph/block grouping.
    /// </summary>
    public static class WindowsOcrService
    {
        public static bool IsAvailable()
        {
            try
            {
                return OcrEngine.AvailableRecognizerLanguages != null;
            }
            catch
            {
                return false;
            }
        }

        public static List<string> GetInstalledLanguageTags()
        {
            var result = new List<string>();
            try
            {
                var langs = OcrEngine.AvailableRecognizerLanguages;
                if (langs == null) return result;
                foreach (Language lang in langs)
                {
                    if (lang != null && !string.IsNullOrEmpty(lang.LanguageTag))
                        result.Add(lang.LanguageTag);
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("WindowsOcrService.GetInstalledLanguageTags", diagEx); }
            return result;
        }

        public static Task<OcrRecognitionResult> RecognizeBitmapAsync(Bitmap sourceBitmap, string preferredSourceLang, CancellationToken ct)
        {
            return Task.Run(delegate
            {
                if (sourceBitmap == null)
                    return new OcrRecognitionResult { Success = false, Error = "截图图像为空" };
                if (!IsAvailable())
                    return new OcrRecognitionResult { Success = false, Error = "当前 Windows 系统不支持内置 OCR 组件（需要 Windows 10/11）。" };

                try
                {
                    ct.ThrowIfCancellationRequested();
                    string langTagUsed;
                    OcrEngine engine = CreateOcrEngine(preferredSourceLang, out langTagUsed);
                    if (engine == null)
                        return new OcrRecognitionResult { Success = false, Error = "未找到可用的 Windows OCR 语言包，请在系统设置中安装中文或英语语言包。" };

                    int origW = sourceBitmap.Width;
                    int origH = sourceBitmap.Height;
                    double avgLuma = EstimateAverageLuminance(sourceBitmap);

                    List<RawOcrLine> primaryLines = RunSinglePass(engine, sourceBitmap, false, ct);
                    List<RawOcrLine> bestLines = primaryLines;

                    // Dark UI / terminal / game HUDs benefit hugely from an inverted high-contrast second pass
                    if (avgLuma < 118.0 || primaryLines.Count == 0)
                    {
                        ct.ThrowIfCancellationRequested();
                        List<RawOcrLine> invertedLines = RunSinglePass(engine, sourceBitmap, true, ct);
                        if (ScoreOcrLines(invertedLines) > ScoreOcrLines(primaryLines) * 1.08)
                        {
                            bestLines = invertedLines;
                        }
                    }

                    var blocks = GroupLinesIntoBlocks(bestLines, origW, origH);
                    string rawText = string.Join("\n", blocks.Select(b => b.Text).ToArray());

                    return new OcrRecognitionResult
                    {
                        Success = true,
                        LanguageUsed = langTagUsed,
                        RawText = rawText,
                        Blocks = blocks
                    };
                }
                catch (OperationCanceledException)
                {
                    return new OcrRecognitionResult { Success = false, Error = "已取消识别" };
                }
                catch (Exception ex)
                {
                    return new OcrRecognitionResult { Success = false, Error = "文字识别失败：" + ex.Message };
                }
            }, ct);
        }

        private class RawOcrLine
        {
            public double X;
            public double Y;
            public double Width;
            public double Height;
            public string Text;
        }

        private static OcrEngine CreateOcrEngine(string preferredSourceLang, out string langTagUsed)
        {
            langTagUsed = "auto";
            List<string> installed = GetInstalledLanguageTags();
            string matchedTag = FindBestLanguageTag(installed, preferredSourceLang);

            if (!string.IsNullOrEmpty(matchedTag))
            {
                try
                {
                    var langObj = new Language(matchedTag);
                    OcrEngine eng = OcrEngine.TryCreateFromLanguage(langObj);
                    if (eng != null)
                    {
                        langTagUsed = matchedTag;
                        return eng;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("WindowsOcrService.CreateOcrEngine", diagEx); }
            }

            OcrEngine profileEng = OcrEngine.TryCreateFromUserProfileLanguages();
            if (profileEng != null)
            {
                langTagUsed = installed.Count > 0 ? installed[0] : "profile";
                return profileEng;
            }

            return null;
        }

        private static string FindBestLanguageTag(List<string> installed, string pref)
        {
            if (installed == null || installed.Count == 0) return null;
            string p = (pref ?? "auto").Trim().ToLowerInvariant();
            if (p == "zh" || p == "zh-cn" || p == "zh-hans")
            {
                string hit = installed.FirstOrDefault(t => t.StartsWith("zh-Hans", StringComparison.OrdinalIgnoreCase) || t.StartsWith("zh-CN", StringComparison.OrdinalIgnoreCase));
                if (hit != null) return hit;
            }
            else if (p == "zh-tw" || p == "zh-hant")
            {
                string hit = installed.FirstOrDefault(t => t.StartsWith("zh-Hant", StringComparison.OrdinalIgnoreCase) || t.StartsWith("zh-TW", StringComparison.OrdinalIgnoreCase));
                if (hit != null) return hit;
            }
            else if (p == "tl" || p == "fil")
            {
                // Filipino/Tagalog uses Latin script: prefer fil/tl pack if installed, otherwise en/zh-Hans (both read Latin accurately)
                string hit = installed.FirstOrDefault(t => t.StartsWith("fil", StringComparison.OrdinalIgnoreCase) || t.StartsWith("tl", StringComparison.OrdinalIgnoreCase));
                if (hit != null) return hit;
                string enHit = installed.FirstOrDefault(t => t.StartsWith("en", StringComparison.OrdinalIgnoreCase));
                if (enHit != null) return enHit;
            }
            else if (p != "auto")
            {
                string hit = installed.FirstOrDefault(t => t.StartsWith(p, StringComparison.OrdinalIgnoreCase));
                if (hit != null) return hit;
            }

            // Default "auto": prefer zh-Hans (handles both Chinese + English well on Windows), else first available
            string zhDefault = installed.FirstOrDefault(t => t.StartsWith("zh-Hans", StringComparison.OrdinalIgnoreCase) || t.StartsWith("zh-CN", StringComparison.OrdinalIgnoreCase));
            return zhDefault ?? installed[0];
        }

        private static List<RawOcrLine> RunSinglePass(OcrEngine ocrEngine, Bitmap sourceBitmap, bool invertContrast, CancellationToken ct)
        {
            double scale;
            int pad;
            byte[] pngBytes = PrepareOcrPngBytes(sourceBitmap, invertContrast, out scale, out pad);
            ct.ThrowIfCancellationRequested();

            using var ras = new InMemoryRandomAccessStream();
            using var writer = new DataWriter(ras);
            writer.WriteBytes(pngBytes);
            writer.StoreAsync().AsTask().GetAwaiter().GetResult();
            writer.FlushAsync().AsTask().GetAwaiter().GetResult();
            writer.DetachStream();
            ras.Seek(0);

            BitmapDecoder decoder = BitmapDecoder.CreateAsync(ras).AsTask().GetAwaiter().GetResult();
            using SoftwareBitmap softwareBitmap = decoder.GetSoftwareBitmapAsync().AsTask().GetAwaiter().GetResult();
            ct.ThrowIfCancellationRequested();

            OcrResult ocrResult = ocrEngine.RecognizeAsync(softwareBitmap).AsTask().GetAwaiter().GetResult();
            return ExtractLinesFromOcrResult(ocrResult, scale, pad, sourceBitmap.Width, sourceBitmap.Height);
        }

        private static byte[] PrepareOcrPngBytes(Bitmap src, bool invertContrast, out double scale, out int padPx)
        {
            int maxDim = Math.Max(src.Width, src.Height);
            if (maxDim <= 420) scale = 3.0;
            else if (maxDim <= 900) scale = 2.4;
            else if (maxDim <= 1400) scale = 1.8;
            else scale = 1.0;

            const int MaxAllowedDim = 2500;
            if (maxDim * scale > MaxAllowedDim)
                scale = Math.Max(1.0, (double)MaxAllowedDim / Math.Max(1, maxDim));

            padPx = 24;
            int scaledW = Math.Max(1, (int)Math.Round(src.Width * scale));
            int scaledH = Math.Max(1, (int)Math.Round(src.Height * scale));
            int outW = scaledW + padPx * 2;
            int outH = scaledH + padPx * 2;

            Color edgeBg = SampleEdgeColor(src);
            if (invertContrast)
                edgeBg = Color.FromArgb(255, 255 - edgeBg.R, 255 - edgeBg.G, 255 - edgeBg.B);

            using (var canvas = new Bitmap(outW, outH, PixelFormat.Format32bppArgb))
            {
                using (var g = Graphics.FromImage(canvas))
                {
                    g.Clear(edgeBg);
                    g.InterpolationMode = InterpolationMode.HighQualityBicubic;
                    g.SmoothingMode = SmoothingMode.HighQuality;
                    g.PixelOffsetMode = PixelOffsetMode.HighQuality;
                    g.CompositingQuality = CompositingQuality.HighQuality;

                    if (invertContrast)
                    {
                        using (var ia = new ImageAttributes())
                        {
                            // Invert luminance + gentle 1.15x contrast boost for crisp dark-on-light OCR
                            float c = 1.15f;
                            float t = 0.5f * (1.0f - c);
                            var cm = new ColorMatrix(new float[][]
                            {
                                new float[] { -c,  0,  0, 0, 0 },
                                new float[] {  0, -c,  0, 0, 0 },
                                new float[] {  0,  0, -c, 0, 0 },
                                new float[] {  0,  0,  0, 1, 0 },
                                new float[] { c + t, c + t, c + t, 0, 1 }
                            });
                            ia.SetColorMatrix(cm);
                            g.DrawImage(src, new Rectangle(padPx, padPx, scaledW, scaledH), 0, 0, src.Width, src.Height, GraphicsUnit.Pixel, ia);
                        }
                    }
                    else
                    {
                        g.DrawImage(src, new Rectangle(padPx, padPx, scaledW, scaledH));
                    }
                }

                using (var ms = new MemoryStream())
                {
                    canvas.Save(ms, ImageFormat.Png);
                    return ms.ToArray();
                }
            }
        }

        private class RawOcrWord
        {
            public string Text;
            public double X;
            public double Y;
            public double Width;
            public double Height;
        }

        private static bool IsLikelyLeadingUiIconToken(string text)
        {
            if (string.IsNullOrEmpty(text)) return false;
            string t = text.Trim();
            if (t.Length == 0 || t.Length > 2) return false;
            if (t.Length == 2)
            {
                return t == "()" || t == "[]" || t == "{}" || t == "->" || t == ">>" || t == "::" || t == "..";
            }
            char c = t[0];
            if (IsCjkOrFullWidth(c)) return false;
            // Symbols & circular/checkbox icon lookalikes frequently misread by Windows OCR from UI icons (✓, ○, ●, □, ■, ▶)
            if (c == '@' || c == '©' || c == '®' || c == '•' || c == '·' || c == '·' || c == '*' || c == '+' || c == '-' || c == '>'
                || c == '○' || c == '●' || c == '◎' || c == '□' || c == '■' || c == '▪' || c == '▫'
                || c == '✓' || c == '✔' || c == '✕' || c == '✖' || c == '◇' || c == '◆' || c == '△' || c == '▶' || c == '▷'
                || c == '☆' || c == '★' || c == 'O' || c == 'o' || c == '0' || c == 'Q' || c == 'V' || c == 'v' || c == 'C' || c == 'c')
                return true;
            return !char.IsLetterOrDigit(c);
        }

        private static List<RawOcrLine> ExtractLinesFromOcrResult(OcrResult ocrResult, double scale, int padPx, int origW, int origH)
        {
            var list = new List<RawOcrLine>();
            if (ocrResult == null || ocrResult.Lines == null) return list;

            foreach (OcrLine line in ocrResult.Lines)
            {
                if (line == null || line.Words == null) continue;

                var parsedWords = new List<RawOcrWord>();
                foreach (OcrWord w in line.Words)
                {
                    if (w == null) continue;
                    string wt = (w.Text ?? "").Trim();
                    var rect = w.BoundingRect;
                    if (string.IsNullOrEmpty(wt) || rect.Width <= 0 || rect.Height <= 0) continue;

                    parsedWords.Add(new RawOcrWord
                    {
                        Text = wt,
                        X = (rect.X - padPx) / scale,
                        Y = (rect.Y - padPx) / scale,
                        Width = rect.Width / scale,
                        Height = rect.Height / scale
                    });
                }

                if (parsedWords.Count == 0) continue;

                // Strip leading UI icons (like circular checkmarks misread as "@" / "O" / "o" / "©")
                // separated from the real text by a clear icon-to-label gap so original UI icons stay 100% intact!
                if (parsedWords.Count >= 2 && IsLikelyLeadingUiIconToken(parsedWords[0].Text))
                {
                    var w0 = parsedWords[0];
                    var w1 = parsedWords[1];
                    double gap01 = w1.X - (w0.X + w0.Width);
                    double avgH = parsedWords.Average(pw => pw.Height);
                    double aspect = w0.Width / Math.Max(1.0, w0.Height);

                    // Compute typical normal word gap on the rest of the line
                    double typicalGap = avgH * 0.35;
                    if (parsedWords.Count >= 3)
                    {
                        var otherGaps = new List<double>();
                        for (int gi = 1; gi < parsedWords.Count - 1; gi++)
                        {
                            double g = parsedWords[gi + 1].X - (parsedWords[gi].X + parsedWords[gi].Width);
                            if (g > 0.5) otherGaps.Add(g);
                        }
                        if (otherGaps.Count > 0)
                        {
                            otherGaps.Sort();
                            typicalGap = Math.Max(2.0, otherGaps[otherGaps.Count / 2]);
                        }
                    }

                    bool isNonLetterSymbol = w0.Text.Length == 1 && !char.IsLetterOrDigit(w0.Text[0]);
                    bool hasIconGap = gap01 >= Math.Max(6.5, avgH * 0.58) || (gap01 >= typicalGap * 2.1 && gap01 >= 5.5);
                    bool looksLikeSquareIcon = aspect >= 0.55 && aspect <= 1.65;

                    if (hasIconGap && (isNonLetterSymbol || looksLikeSquareIcon))
                    {
                        parsedWords.RemoveAt(0);
                    }
                }

                double minX = double.MaxValue, minY = double.MaxValue;
                double maxX = double.MinValue, maxY = double.MinValue;
                var wordTexts = new List<string>(parsedWords.Count);
                for (int wi = 0; wi < parsedWords.Count; wi++)
                {
                    var pw = parsedWords[wi];
                    wordTexts.Add(pw.Text);
                    if (pw.X < minX) minX = pw.X;
                    if (pw.Y < minY) minY = pw.Y;
                    if (pw.X + pw.Width > maxX) maxX = pw.X + pw.Width;
                    if (pw.Y + pw.Height > maxY) maxY = pw.Y + pw.Height;
                }

                if (wordTexts.Count == 0 || minX >= maxX || minY >= maxY) continue;

                string joined = NormalizeLineText(wordTexts);
                if (string.IsNullOrWhiteSpace(joined)) continue;

                double ox = Math.Max(0.0, minX);
                double oy = Math.Max(0.0, minY);
                double ox2 = Math.Min((double)origW, maxX);
                double oy2 = Math.Min((double)origH, maxY);
                double ow = Math.Max(4.0, ox2 - ox);
                double oh = Math.Max(6.0, oy2 - oy);

                list.Add(new RawOcrLine
                {
                    X = ox,
                    Y = oy,
                    Width = ow,
                    Height = oh,
                    Text = joined
                });
            }

            return list;
        }

        /// <summary>
        /// Cleans spurious spaces Windows zh-Hans OCR inserts between CJK characters
        /// while preserving normal spaces between Latin words and numbers.
        /// </summary>
        public static string NormalizeLineText(IList<string> words)
        {
            if (words == null || words.Count == 0) return "";
            var sb = new StringBuilder();
            for (int i = 0; i < words.Count; i++)
            {
                string cur = (words[i] ?? "").Trim();
                if (cur.Length == 0) continue;
                if (sb.Length > 0)
                {
                    char prevLast = sb[sb.Length - 1];
                    char curFirst = cur[0];
                    bool needSpace = ShouldInsertSpace(prevLast, curFirst);
                    if (needSpace) sb.Append(' ');
                }
                sb.Append(cur);
            }
            return sb.ToString().Trim();
        }

        private static bool IsCjkOrFullWidth(char ch)
        {
            return (ch >= '\u4E00' && ch <= '\u9FFF')
                || (ch >= '\u3400' && ch <= '\u4DBF')
                || (ch >= '\u3000' && ch <= '\u303F')
                || (ch >= '\u3040' && ch <= '\u30FF')
                || (ch >= '\uAC00' && ch <= '\uD7AF')
                || (ch >= '\uFF00' && ch <= '\uFFEF');
        }

        private static bool ShouldInsertSpace(char prevLast, char curFirst)
        {
            if (IsCjkOrFullWidth(prevLast) && IsCjkOrFullWidth(curFirst)) return false;
            if (curFirst == '.' || curFirst == ',' || curFirst == ';' || curFirst == ':' || curFirst == '!' || curFirst == '?' || curFirst == ')' || curFirst == ']' || curFirst == '}')
                return false;
            if (prevLast == '(' || prevLast == '[' || prevLast == '{')
                return false;
            return true;
        }

        private static double ScoreOcrLines(List<RawOcrLine> lines)
        {
            if (lines == null || lines.Count == 0) return 0;
            double score = 0;
            for (int i = 0; i < lines.Count; i++)
            {
                string t = lines[i].Text ?? "";
                for (int j = 0; j < t.Length; j++)
                {
                    char c = t[j];
                    if (IsCjkOrFullWidth(c)) score += 2.0;
                    else if (char.IsLetterOrDigit(c)) score += 1.0;
                }
            }
            return score;
        }

        /// <summary>
        /// Preserves strict 1-to-1 line correspondence (1 visual line = 1 OcrTextBlock) so every translated line
        /// renders at the EXACT same (X, Y) position and SAME single line as the original screenshot —
        /// NEVER merging separate vertical rows into a mashed multi-line blob!
        /// </summary>
        private static List<OcrTextBlock> GroupLinesIntoBlocks(List<RawOcrLine> lines, int imgW, int imgH)
        {
            var blocks = new List<OcrTextBlock>();
            if (lines == null || lines.Count == 0) return blocks;

            // Sort in natural reading order: top-to-bottom (grouping lines within 6px of same Y), then left-to-right
            var sorted = lines.OrderBy(l => Math.Round(l.Y / 6.0)).ThenBy(l => l.X).ToList();

            for (int i = 0; i < sorted.Count; i++)
            {
                var ln = sorted[i];
                double bx = Math.Max(0.0, ln.X);
                double by = Math.Max(0.0, ln.Y);
                double bw = Math.Min(imgW - bx, Math.Max(10.0, ln.Width));
                double bh = Math.Min(imgH - by, Math.Max(10.0, ln.Height));

                blocks.Add(new OcrTextBlock
                {
                    Id = i,
                    X = bx,
                    Y = by,
                    Width = bw,
                    Height = bh,
                    AvgLineHeight = ln.Height,
                    LineCount = 1,
                    Text = (ln.Text ?? "").Trim()
                });
            }

            return blocks;
        }

        private static double EstimateAverageLuminance(Bitmap bmp)
        {
            try
            {
                int stepX = Math.Max(1, bmp.Width / 24);
                int stepY = Math.Max(1, bmp.Height / 24);
                double sum = 0;
                int cnt = 0;
                for (int y = 0; y < bmp.Height; y += stepY)
                {
                    for (int x = 0; x < bmp.Width; x += stepX)
                    {
                        Color c = bmp.GetPixel(x, y);
                        sum += 0.299 * c.R + 0.587 * c.G + 0.114 * c.B;
                        cnt++;
                    }
                }
                return cnt > 0 ? sum / cnt : 128.0;
            }
            catch { return 128.0; }
        }

        private static Color SampleEdgeColor(Bitmap bmp)
        {
            try
            {
                long r = 0, g = 0, b = 0, cnt = 0;
                int w = bmp.Width;
                int h = bmp.Height;
                int stepX = Math.Max(1, w / 16);
                int stepY = Math.Max(1, h / 16);
                for (int x = 0; x < w; x += stepX)
                {
                    Color c1 = bmp.GetPixel(x, 0);
                    Color c2 = bmp.GetPixel(x, h - 1);
                    r += c1.R + c2.R; g += c1.G + c2.G; b += c1.B + c2.B; cnt += 2;
                }
                for (int y = 0; y < h; y += stepY)
                {
                    Color c1 = bmp.GetPixel(0, y);
                    Color c2 = bmp.GetPixel(w - 1, y);
                    r += c1.R + c2.R; g += c1.G + c2.G; b += c1.B + c2.B; cnt += 2;
                }
                if (cnt == 0) return Color.White;
                return Color.FromArgb(255, (int)(r / cnt), (int)(g / cnt), (int)(b / cnt));
            }
            catch { return Color.White; }
        }
    }
}
