using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Text;
using System.Linq;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;
using Brush = System.Windows.Media.Brush;
using Brushes = System.Windows.Media.Brushes;
using Color = System.Windows.Media.Color;
using FontFamily = System.Windows.Media.FontFamily;

namespace DeskPilot
{
    public partial class ScreenshotTranslatePopupWindow
    {
        /// <summary>
        /// Renders seamless in-place translated overlay directly onto a clone of the captured screenshot:
        /// - 100% opaque (Alpha=255) local perimeter-sampled background fill (ZERO original text bleed-through)
        /// - Zero wireframe border boxes around text
        /// - Strict column left-alignment snapping + harmonized font size + zero ellipsis truncation.
        /// </summary>
        public static Bitmap RenderTranslatedOverlayBitmap(Bitmap original, List<OcrTextBlock> blocks)
        {
            var bmp = new Bitmap(original.Width, original.Height, System.Drawing.Imaging.PixelFormat.Format32bppArgb);
            using (var g = Graphics.FromImage(bmp))
            {
                g.DrawImage(original, 0, 0, original.Width, original.Height);
                g.SmoothingMode = SmoothingMode.AntiAlias;
                g.CompositingQuality = CompositingQuality.HighQuality;
                g.PixelOffsetMode = PixelOffsetMode.HighQuality;

                if (blocks == null || blocks.Count == 0) return bmp;

                var blockBgs = new System.Drawing.Color[blocks.Count];
                var shouldPaint = new bool[blocks.Count];
                for (int i = 0; i < blocks.Count; i++)
                {
                    var blk = blocks[i];
                    if (blk == null || string.IsNullOrWhiteSpace(blk.TranslatedText)) continue;

                    string compactRaw = (blk.Text ?? "").Replace(" ", "").Trim();
                    string compactClean = (blk.CleanedText ?? "").Replace(" ", "").Trim();
                    string compactTrans = (blk.TranslatedText ?? "").Replace(" ", "").Trim();
                    bool unchangedSameLang = !DeepSeekTranslateService.HasTranslatableForeignText(blk.Text)
                        && (string.Equals(compactRaw, compactTrans, StringComparison.OrdinalIgnoreCase)
                            || string.Equals(compactClean, compactTrans, StringComparison.OrdinalIgnoreCase));
                    if (unchangedSameLang) continue;

                    shouldPaint[i] = true;
                    System.Drawing.Color bg = SampleBlockBorderColor(original, blk);
                    blockBgs[i] = bg;

                    float erasePadX = 4f;
                    float erasePadY = 3f;
                    float ex = Math.Max(0f, (float)blk.X - erasePadX);
                    float ey = Math.Max(0f, (float)blk.Y - erasePadY);
                    float ew = Math.Min(original.Width - ex, (float)blk.Width + erasePadX * 2f);
                    float eh = Math.Min(original.Height - ey, (float)blk.Height + erasePadY * 2f);

                    using (var eraseBrush = new System.Drawing.SolidBrush(System.Drawing.Color.FromArgb(255, bg.R, bg.G, bg.B)))
                    {
                        g.FillRectangle(eraseBrush, ex, ey, ew, eh);
                    }
                }

                // Detect vertical left-aligned columns (checklists, menus, paragraphs) so sibling items snap
                // to a shared crisp left X and harmonized line height.
                var alignedLeftX = new float[blocks.Count];
                var harmonizedLineH = new double[blocks.Count];
                for (int i = 0; i < blocks.Count; i++)
                {
                    alignedLeftX[i] = blocks[i] != null ? (float)blocks[i].X : 0f;
                    harmonizedLineH[i] = blocks[i] != null ? (blocks[i].AvgLineHeight > 0 ? blocks[i].AvgLineHeight : blocks[i].Height) : 14.0;
                }

                var visitedCol = new bool[blocks.Count];
                for (int i = 0; i < blocks.Count; i++)
                {
                    if (visitedCol[i] || blocks[i] == null) continue;
                    var colMembers = new List<int> { i };
                    visitedCol[i] = true;
                    double refX = blocks[i].X;
                    for (int j = i + 1; j < blocks.Count; j++)
                    {
                        if (visitedCol[j] || blocks[j] == null) continue;
                        if (Math.Abs(blocks[j].X - refX) <= 10.0)
                        {
                            colMembers.Add(j);
                            visitedCol[j] = true;
                        }
                    }
                    if (colMembers.Count >= 2)
                    {
                        var xs = colMembers.Select(idx => (float)blocks[idx].X).OrderBy(v => v).ToList();
                        float snapX = xs[xs.Count / 2];
                        var hs = colMembers.Select(idx => harmonizedLineH[idx]).OrderBy(v => v).ToList();
                        double medianH = hs[hs.Count / 2];
                        for (int k = 0; k < colMembers.Count; k++)
                        {
                            int idx = colMembers[k];
                            alignedLeftX[idx] = snapX;
                            if (Math.Abs(harmonizedLineH[idx] - medianH) <= Math.Max(4.0, medianH * 0.30))
                                harmonizedLineH[idx] = medianH;
                        }
                    }
                }

                for (int i = 0; i < blocks.Count; i++)
                {
                    if (!shouldPaint[i]) continue;
                    var blk = blocks[i];
                    if (blk == null || string.IsNullOrWhiteSpace(blk.TranslatedText)) continue;

                    System.Drawing.Color bg = blockBgs[i];
                    double luma = 0.299 * bg.R + 0.587 * bg.G + 0.114 * bg.B;
                    System.Drawing.Color fg = luma > 140.0
                        ? System.Drawing.Color.FromArgb(255, 17, 24, 39)
                        : System.Drawing.Color.FromArgb(255, 248, 250, 252);

                    float safeLeft = 4f;
                    float safeRight = original.Width - 4f;
                    float safeBottom = original.Height - 2f;
                    float blkTop = (float)blk.Y;
                    float blkBot = (float)(blk.Y + blk.Height);
                    float blkLeft = alignedLeftX[i];
                    float blkRight = (float)(blk.X + blk.Width);

                    for (int j = 0; j < blocks.Count; j++)
                    {
                        if (j == i || blocks[j] == null) continue;
                        var o = blocks[j];
                        bool vOverlap = (o.Y < blkBot + 2.0) && (o.Y + o.Height > blkTop - 2.0);
                        if (vOverlap)
                        {
                            if (o.X + o.Width <= blkLeft + 2.0)
                                safeLeft = Math.Max(safeLeft, (float)(o.X + o.Width + 6.0));
                            if (o.X >= blkRight - 2.0)
                                safeRight = Math.Min(safeRight, (float)(o.X - 6.0));
                        }
                        bool hOverlap = (o.X < blkRight + 4.0) && (o.X + o.Width > blkLeft - 4.0);
                        if (hOverlap && o.Y >= blkBot - 2.0)
                        {
                            safeBottom = Math.Min(safeBottom, (float)(o.Y - 3.0));
                        }
                    }

                    bool isSingleLine = blk.LineCount <= 1 || blk.Height <= Math.Max(26.0, blk.AvgLineHeight * 1.45);
                    float baseX = Math.Max(safeLeft, blkLeft);
                    float baseY = Math.Max(1f, blkTop - 2f);
                    float baseW = Math.Max(24f, (float)blk.Width + 4f);
                    float baseH = Math.Max(16f, (float)blk.Height + 4f);

                    float maxRightAvailW = Math.Max(baseW, safeRight - baseX);
                    float maxFullAvailW = Math.Max(baseW, safeRight - safeLeft);
                    float maxAvailH = Math.Max(baseH, safeBottom - baseY);

                    float startSize = (float)Math.Max(11.0, Math.Min(28.0, harmonizedLineH[i] * 0.84));
                    float chosenSize = startSize;
                    float drawX = baseX;
                    float drawY = baseY;
                    float drawW = baseW;
                    float drawH = baseH;

                    bool centerAlign = false;
                    if (blocks.Count == 1 && isSingleLine)
                    {
                        float leftGap = blkLeft - safeLeft;
                        float rightGap = safeRight - blkRight;
                        if (leftGap >= 24f && rightGap >= 24f && Math.Abs(leftGap - rightGap) <= 12f)
                            centerAlign = true;
                    }
                    float activeMaxW = centerAlign ? maxFullAvailW : maxRightAvailW;

                    using (var measureSf = new StringFormat(StringFormat.GenericTypographic))
                    {
                        measureSf.FormatFlags = StringFormatFlags.MeasureTrailingSpaces;
                        measureSf.Trimming = StringTrimming.None;

                        bool fitted = false;
                        if (isSingleLine)
                        {
                            for (float sz = startSize; sz >= 8.0f; sz -= 0.5f)
                            {
                                using (var f = new Font("Microsoft YaHei UI", sz, System.Drawing.FontStyle.Regular, GraphicsUnit.Pixel))
                                {
                                    SizeF oneLine = g.MeasureString(blk.TranslatedText, f, 4000, measureSf);
                                    float needW = oneLine.Width + 6f;
                                    if (needW <= activeMaxW && oneLine.Height <= Math.Max(baseH + 4f, maxAvailH + 2f))
                                    {
                                        chosenSize = sz;
                                        drawW = Math.Max(baseW, needW);
                                        if (centerAlign)
                                        {
                                            float cx = blkLeft + (float)blk.Width * 0.5f;
                                            drawX = Math.Max(safeLeft, Math.Min(safeRight - drawW, cx - drawW * 0.5f));
                                        }
                                        else
                                        {
                                            drawX = baseX;
                                            drawW = Math.Min(safeRight - drawX, drawW);
                                        }
                                        drawH = Math.Max(baseH, oneLine.Height + 2f);
                                        fitted = true;
                                        break;
                                    }
                                }
                            }
                        }

                        if (!fitted)
                        {
                            for (float sz = startSize; sz >= 8.0f; sz -= 0.5f)
                            {
                                using (var f = new Font("Microsoft YaHei UI", sz, System.Drawing.FontStyle.Regular, GraphicsUnit.Pixel))
                                {
                                    SizeF wrapped = g.MeasureString(blk.TranslatedText, f, new SizeF(Math.Max(20f, activeMaxW - 4f), 4000f), measureSf);
                                    if (wrapped.Height <= maxAvailH + 2f && wrapped.Width <= activeMaxW)
                                    {
                                        chosenSize = sz;
                                        drawW = Math.Max(baseW, Math.Min(activeMaxW, wrapped.Width + 6f));
                                        drawX = centerAlign
                                            ? Math.Max(safeLeft, Math.Min(safeRight - drawW, (blkLeft + (float)blk.Width * 0.5f) - drawW * 0.5f))
                                            : baseX;
                                        drawH = Math.Max(baseH, Math.Min(maxAvailH, wrapped.Height + 2f));
                                        fitted = true;
                                        break;
                                    }
                                }
                            }
                        }

                        if (!fitted)
                        {
                            chosenSize = 8.5f;
                            drawX = centerAlign ? safeLeft : baseX;
                            drawW = Math.Max(20f, safeRight - drawX);
                            drawH = maxAvailH;
                        }
                    }

                    if (drawX < blkLeft - 4f || drawX + drawW > blkRight + 4f || drawY + drawH > blkBot + 3f)
                    {
                        using (var extBg = new System.Drawing.SolidBrush(System.Drawing.Color.FromArgb(255, bg.R, bg.G, bg.B)))
                        {
                            g.FillRectangle(extBg, Math.Max(0f, drawX - 2f), Math.Max(0f, drawY - 1f),
                                Math.Min(original.Width - Math.Max(0f, drawX - 2f), drawW + 4f),
                                Math.Min(original.Height - Math.Max(0f, drawY - 1f), drawH + 2f));
                        }
                    }

                    g.TextRenderingHint = luma > 140.0 ? TextRenderingHint.ClearTypeGridFit : TextRenderingHint.AntiAliasGridFit;
                    using (var drawSf = new StringFormat(StringFormat.GenericTypographic))
                    {
                        drawSf.Alignment = centerAlign ? StringAlignment.Center : StringAlignment.Near;
                        drawSf.LineAlignment = StringAlignment.Center;
                        drawSf.Trimming = StringTrimming.None;

                        var textRect = new RectangleF(drawX, drawY, Math.Max(12f, drawW), Math.Max(12f, drawH));
                        using (var font = new Font("Microsoft YaHei UI", chosenSize, System.Drawing.FontStyle.Regular, GraphicsUnit.Pixel))
                        using (var textBrush = new System.Drawing.SolidBrush(fg))
                        {
                            g.DrawString(blk.TranslatedText, font, textBrush, textRect, drawSf);
                        }
                    }
                }
            }
            return bmp;
        }

        private static System.Drawing.Color SampleBlockBorderColor(Bitmap bmp, OcrTextBlock blk)
        {
            var rs = new List<int>();
            var gs = new List<int>();
            var bs = new List<int>();

            int x1 = Math.Max(0, (int)Math.Floor(blk.X) - 4);
            int y1 = Math.Max(0, (int)Math.Floor(blk.Y) - 4);
            int x2 = Math.Min(bmp.Width - 1, (int)Math.Ceiling(blk.X + blk.Width) + 4);
            int y2 = Math.Min(bmp.Height - 1, (int)Math.Ceiling(blk.Y + blk.Height) + 4);

            int stepX = Math.Max(1, (x2 - x1) / 14);
            int stepY = Math.Max(1, (y2 - y1) / 8);

            for (int x = x1; x <= x2; x += stepX)
            {
                System.Drawing.Color c1 = bmp.GetPixel(x, y1);
                System.Drawing.Color c2 = bmp.GetPixel(x, y2);
                rs.Add(c1.R); gs.Add(c1.G); bs.Add(c1.B);
                rs.Add(c2.R); gs.Add(c2.G); bs.Add(c2.B);
            }
            for (int y = y1; y <= y2; y += stepY)
            {
                System.Drawing.Color c1 = bmp.GetPixel(x1, y);
                System.Drawing.Color c2 = bmp.GetPixel(x2, y);
                rs.Add(c1.R); gs.Add(c1.G); bs.Add(c1.B);
                rs.Add(c2.R); gs.Add(c2.G); bs.Add(c2.B);
            }

            if (rs.Count == 0) return System.Drawing.Color.White;
            rs.Sort(); gs.Sort(); bs.Sort();
            int mid = rs.Count / 2;
            return System.Drawing.Color.FromArgb(255, rs[mid], gs[mid], bs[mid]);
        }

        // =========================================================================
        // Crisp DPI-Independent Vector Icon & Dark Dropdown Helpers
        // =========================================================================

        private static Path MakeVectorPath(string pathData, Brush stroke, double thickness, double width, double height)
        {
            return new Path
            {
                Data = Geometry.Parse(pathData),
                Stroke = stroke,
                StrokeThickness = thickness,
                StrokeStartLineCap = PenLineCap.Round,
                StrokeEndLineCap = PenLineCap.Round,
                StrokeLineJoin = PenLineJoin.Round,
                Stretch = Stretch.Uniform,
                Width = width,
                Height = height,
                VerticalAlignment = VerticalAlignment.Center,
                HorizontalAlignment = HorizontalAlignment.Center,
                IsHitTestVisible = false
            };
        }

        private static UIElement MakeChevronGlyph(Brush stroke)
        {
            return MakeVectorPath("M 1,2 L 4.5,5.5 L 8,2", stroke, 1.35, 8, 5);
        }

        private static UIElement MakeSwapGlyph(Brush stroke)
        {
            return MakeVectorPath("M 2,5 L 13,5 M 10,2 L 13,5 L 10,8 M 13,11 L 2,11 M 5,8 L 2,11 L 5,14", stroke, 1.3, 14, 13);
        }

        private static UIElement MakeOverlayToggleGlyph(Brush stroke, bool showOverlayActive)
        {
            var g = new Grid { Width = 17, Height = 16, IsHitTestVisible = false };
            // Subtle page/translation badge matching reference icon (with coral-red corner dot when translated overlay is active)
            g.Children.Add(MakeVectorPath(
                "M 2,3 L 9,3 L 9,10 L 2,10 Z M 4,6.5 L 7,6.5 M 5.5,4.5 L 5.5,8.5 M 10,7 L 14.5,7 L 14.5,14 L 7.5,14 L 7.5,11",
                stroke, 1.25, 15, 14));
            if (showOverlayActive)
            {
                var dot = new Ellipse
                {
                    Width = 5,
                    Height = 5,
                    Fill = UiTheme.BrushHex("#F04E3E"),
                    HorizontalAlignment = HorizontalAlignment.Left,
                    VerticalAlignment = VerticalAlignment.Top,
                    Margin = new Thickness(0, 0, 0, 0)
                };
                g.Children.Add(dot);
            }
            return g;
        }

        private static UIElement MakeCopyGlyph(Brush stroke)
        {
            return MakeVectorPath(
                "M 5,2 L 12,2 L 14,4 L 14,13 L 5,13 Z M 7.5,6 L 11.5,6 M 7.5,8.5 L 11.5,8.5 M 7.5,11 L 10,11 M 2.5,5 L 2.5,15 L 11,15",
                stroke, 1.25, 14, 15);
        }

        private static UIElement MakeCheckGlyph(Brush stroke)
        {
            return MakeVectorPath("M 2,8 L 6,12 L 13.5,3.5", stroke, 1.8, 14, 13);
        }

        private static UIElement MakePopoutGlyph(Brush stroke)
        {
            return MakeVectorPath(
                "M 10,2 L 14,2 L 14,6 M 7,9 L 14,2 M 13,9 L 13,13.5 L 2.5,13.5 L 2.5,3 L 7,3",
                stroke, 1.3, 14, 14);
        }

        private static UIElement MakePinGlyph(Brush stroke)
        {
            return MakeVectorPath(
                "M 9.5,2 L 14,6.5 L 11.5,9 L 11.5,11.5 L 9.5,11.5 L 7,9 L 3,13 L 7,9 L 4.5,6.5 L 4.5,4.5 L 7,4.5 Z",
                stroke, 1.25, 14, 14);
        }

        private static UIElement MakeRefreshGlyph(Brush stroke)
        {
            return MakeVectorPath(
                "M 13,7.5 A 5.5,5.5 0 1 1 11.4,3.6 M 11.8,1.5 L 12.2,4.6 L 9.1,4.6",
                stroke, 1.35, 14, 14);
        }

        private static UIElement MakeCloseGlyph(Brush stroke)
        {
            return MakeVectorPath("M 3,3 L 12,12 M 12,3 L 3,12", stroke, 1.45, 12, 12);
        }

        private static void ShowDarkOptionMenu(
            UIElement anchor,
            IList<TranslateOptionItem> items,
            string selectedCode,
            Action<string> onSelected)
        {
            var menu = new ContextMenu
            {
                PlacementTarget = anchor,
                Placement = PlacementMode.Bottom,
                VerticalOffset = 6,
                HasDropShadow = true,
                Background = UiTheme.BrushHex("#2B2D30"),
                BorderBrush = UiTheme.BrushHex("#44474E"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(4)
            };

            var menuTpl = new ControlTemplate(typeof(ContextMenu));
            var rootBd = new FrameworkElementFactory(typeof(Border));
            rootBd.SetValue(Border.BackgroundProperty, UiTheme.BrushHex("#2B2D30"));
            rootBd.SetValue(Border.BorderBrushProperty, UiTheme.BrushHex("#44474E"));
            rootBd.SetValue(Border.BorderThicknessProperty, new Thickness(1));
            rootBd.SetValue(Border.CornerRadiusProperty, new CornerRadius(6));
            rootBd.SetValue(Border.PaddingProperty, new Thickness(4));

            var sv = new FrameworkElementFactory(typeof(ScrollViewer));
            sv.SetValue(ScrollViewer.MaxHeightProperty, 310.0);
            sv.SetValue(ScrollViewer.VerticalScrollBarVisibilityProperty, ScrollBarVisibility.Auto);
            sv.SetValue(ScrollViewer.HorizontalScrollBarVisibilityProperty, ScrollBarVisibility.Disabled);

            var ip = new FrameworkElementFactory(typeof(ItemsPresenter));
            sv.AppendChild(ip);
            rootBd.AppendChild(sv);
            menuTpl.VisualTree = rootBd;
            menu.Template = menuTpl;

            for (int i = 0; i < items.Count; i++)
            {
                var opt = items[i];
                bool isSel = string.Equals(opt.Code, selectedCode, StringComparison.OrdinalIgnoreCase);

                var row = new DockPanel { MinWidth = 136, Margin = new Thickness(0) };
                var mark = new TextBlock
                {
                    Text = isSel ? "✓" : "",
                    Width = 16,
                    FontSize = 11.5,
                    FontWeight = FontWeights.Bold,
                    Foreground = UiTheme.BrushHex("#F04E3E"),
                    VerticalAlignment = VerticalAlignment.Center
                };
                DockPanel.SetDock(mark, Dock.Left);
                row.Children.Add(mark);
                row.Children.Add(new TextBlock
                {
                    Text = opt.Label,
                    FontSize = 12,
                    FontFamily = new FontFamily("Microsoft YaHei UI"),
                    Foreground = isSel ? Brushes.White : UiTheme.BrushHex("#DCE0E6"),
                    FontWeight = isSel ? FontWeights.SemiBold : FontWeights.Normal,
                    VerticalAlignment = VerticalAlignment.Center
                });

                var mi = new MenuItem { Header = row, Cursor = Cursors.Hand };
                var itemTpl = new ControlTemplate(typeof(MenuItem));
                var ibd = new FrameworkElementFactory(typeof(Border));
                ibd.Name = "ibd";
                ibd.SetValue(Border.CornerRadiusProperty, new CornerRadius(4));
                ibd.SetValue(Border.BackgroundProperty, Brushes.Transparent);
                ibd.SetValue(Border.PaddingProperty, new Thickness(8, 5, 10, 5));
                var cp = new FrameworkElementFactory(typeof(ContentPresenter));
                cp.SetValue(ContentPresenter.ContentSourceProperty, "Header");
                ibd.AppendChild(cp);
                itemTpl.VisualTree = ibd;

                var hl = new Trigger { Property = MenuItem.IsHighlightedProperty, Value = true };
                hl.Setters.Add(new Setter(Border.BackgroundProperty, UiTheme.BrushHex("#3C3F46"), "ibd"));
                itemTpl.Triggers.Add(hl);
                mi.Template = itemTpl;

                string codeCopy = opt.Code;
                mi.Click += delegate
                {
                    if (onSelected != null) onSelected(codeCopy);
                };
                menu.Items.Add(mi);
            }

            menu.IsOpen = true;
        }
    }
}
