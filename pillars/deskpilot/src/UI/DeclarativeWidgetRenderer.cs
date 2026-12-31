using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text.Json;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;

namespace DeskPilot
{
    /// <summary>
    /// Native WPF declarative UI renderer for CustomWidgetManifest (16 atomic Liquid Glass primitives including input/textarea, zero WebView).
    /// </summary>
    public static class DeclarativeWidgetRenderer
    {
        public static UIElement BuildTree(
            CustomWidgetManifest manifest,
            string stateJson,
            Action<string, string> onAction)
        {
            JsonElement stateRoot = default;
            JsonDocument doc = null;
            try
            {
                if (!string.IsNullOrWhiteSpace(stateJson))
                {
                    doc = JsonDocument.Parse(stateJson);
                    stateRoot = doc.RootElement.Clone();
                }
            }
            catch
            {
                stateRoot = default;
            }
            finally
            {
                if (doc != null) doc.Dispose();
            }

            if (manifest == null || manifest.Layout == null)
                return new TextBlock { Text = "空白组件", Foreground = Brushes.White };

            var inputs = new Dictionary<string, TextBox>(StringComparer.OrdinalIgnoreCase);
            var rootWrap = new Border
            {
                Padding = new Thickness(16, 13, 16, 13),
                Background = Brushes.Transparent,
                Child = BuildNode(manifest.Layout, stateRoot, onAction, inputs, 0)
            };
            return rootWrap;
        }

        private static UIElement BuildNode(WidgetNode node, JsonElement state, Action<string, string> onAction, Dictionary<string, TextBox> inputs, int depth)
        {
            if (node == null || depth > 10) return new Border();
            string type = (node.Type ?? "").Trim().ToLowerInvariant();

            switch (type)
            {
                case "vstack": return BuildStack(node, Orientation.Vertical, state, onAction, inputs, depth);
                case "hstack": return BuildStack(node, Orientation.Horizontal, state, onAction, inputs, depth);
                case "grid": return BuildGrid(node, state, onAction, inputs, depth);
                case "card": return BuildCard(node, state, onAction, inputs, depth);
                case "spacer": return BuildSpacer(node);
                case "divider": return BuildDivider(node);
                case "text": return BuildText(node, state);
                case "metric": return BuildMetric(node, state);
                case "badge": return BuildBadge(node, state);
                case "progress": return BuildProgress(node, state);
                case "ring": return BuildRing(node, state);
                case "sparkline": return BuildSparkline(node, state);
                case "button": return BuildButton(node, state, onAction, inputs);
                case "list": return BuildList(node, state, onAction);
                case "input": return BuildInput(node, state, onAction, inputs);
                case "textarea": return BuildTextArea(node, state, onAction, inputs);
                default:
                    return new TextBlock
                    {
                        Text = "?",
                        FontSize = 11,
                        Foreground = UiTheme.BrushHex("#CBD5E1", 180)
                    };
            }
        }

        private static UIElement BuildStack(WidgetNode node, Orientation orientation, JsonElement state, Action<string, string> onAction, Dictionary<string, TextBox> inputs, int depth)
        {
            var sp = new StackPanel { Orientation = orientation };
            ApplyAlign(sp, node.Align, orientation);
            double gap = Math.Max(0, Math.Min(32, node.Spacing));

            if (node.Children != null)
            {
                for (int i = 0; i < node.Children.Count; i++)
                {
                    UIElement childEl = BuildNode(node.Children[i], state, onAction, inputs, depth + 1);
                    if (gap > 0 && i > 0 && childEl is FrameworkElement fe)
                    {
                        Thickness m = fe.Margin;
                        fe.Margin = orientation == Orientation.Vertical
                            ? new Thickness(m.Left, m.Top + gap, m.Right, m.Bottom)
                            : new Thickness(m.Left + gap, m.Top, m.Right, m.Bottom);
                    }
                    sp.Children.Add(childEl);
                }
            }
            return sp;
        }

        private static UIElement BuildGrid(WidgetNode node, JsonElement state, Action<string, string> onAction, Dictionary<string, TextBox> inputs, int depth)
        {
            int cols = Math.Max(1, Math.Min(6, node.Columns > 0 ? node.Columns : 2));
            var grid = new UniformGrid { Columns = cols };
            double gap = Math.Max(0, Math.Min(24, node.Spacing));

            if (node.Children != null)
            {
                for (int i = 0; i < node.Children.Count; i++)
                {
                    UIElement childEl = BuildNode(node.Children[i], state, onAction, inputs, depth + 1);
                    if (gap > 0 && childEl is FrameworkElement fe)
                        fe.Margin = new Thickness(gap * 0.5);
                    grid.Children.Add(childEl);
                }
            }
            return grid;
        }

        private static UIElement BuildCard(WidgetNode node, JsonElement state, Action<string, string> onAction, Dictionary<string, TextBox> inputs, int depth)
        {
            double pad = node.Padding > 0 ? Math.Min(28, node.Padding) : 10;
            double rad = node.Radius > 0 ? Math.Min(28, node.Radius) : 12;
            Brush bg = ParseBrush(node.Bg, UiTheme.BrushHex("#FFFFFF", 28));
            Brush border = ParseBrush(node.Border, UiTheme.BrushHex("#FFFFFF", 42));

            UIElement inner = null;
            if (node.Child != null)
                inner = BuildNode(node.Child, state, onAction, inputs, depth + 1);
            else if (node.Children != null && node.Children.Count > 0)
                inner = BuildStack(node, Orientation.Vertical, state, onAction, inputs, depth);

            return new Border
            {
                CornerRadius = new CornerRadius(rad),
                Background = bg,
                BorderBrush = border,
                BorderThickness = new Thickness(1),
                Padding = new Thickness(pad),
                Child = inner
            };
        }

        private static UIElement BuildSpacer(WidgetNode node)
        {
            double sz = node.Size > 0 ? Math.Min(120, node.Size) : 6;
            return new Border { Width = sz, Height = sz, Background = Brushes.Transparent, IsHitTestVisible = false };
        }

        private static UIElement BuildDivider(WidgetNode node)
        {
            Brush c = ParseBrush(node.Color, UiTheme.BrushHex("#FFFFFF", 46));
            return new Border
            {
                Height = 1,
                Background = c,
                Margin = new Thickness(0, 4, 0, 4),
                SnapsToDevicePixels = true
            };
        }

        private static UIElement BuildText(WidgetNode node, JsonElement state)
        {
            string raw = !string.IsNullOrEmpty(node.Bind)
                ? ResolveBoundText(node.Bind, state)
                : CustomWidgetProtocol.ResolveTemplate(node.Text ?? "", state);

            double size = node.Size > 0 ? Math.Max(9, Math.Min(56, node.Size)) : 12.5;
            Brush fg = ParseBrush(node.Color, Brushes.White);

            var tb = new TextBlock
            {
                Text = raw,
                FontSize = size,
                FontWeight = ParseWeight(node.Weight),
                Foreground = fg,
                TextWrapping = TextWrapping.Wrap,
                TextTrimming = TextTrimming.CharacterEllipsis,
                Effect = LiquidGlassChrome.CreateTextShadow()
            };
            if (node.MaxLines > 0)
                tb.MaxHeight = size * 1.42 * Math.Min(8, node.MaxLines);

            string al = (node.Align ?? "").Trim().ToLowerInvariant();
            if (al == "center") tb.TextAlignment = TextAlignment.Center;
            else if (al == "end" || al == "right") tb.TextAlignment = TextAlignment.Right;

            return tb;
        }

        private static UIElement BuildMetric(WidgetNode node, JsonElement state)
        {
            string val = !string.IsNullOrEmpty(node.Bind)
                ? ResolveBoundText(node.Bind, state)
                : CustomWidgetProtocol.ResolveTemplate(node.Text ?? node.Value.ToString("0.##", CultureInfo.InvariantCulture), state);
            string unit = CustomWidgetProtocol.ResolveTemplate(node.Unit ?? "", state);
            string label = CustomWidgetProtocol.ResolveTemplate(node.Label ?? "", state);
            Brush accent = ParseBrush(node.Accent, UiTheme.BrushHex("#38BDF8"));

            var sp = new StackPanel();
            var valRow = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Bottom };
            valRow.Children.Add(new TextBlock
            {
                Text = string.IsNullOrEmpty(val) ? "0" : val,
                FontSize = node.Size > 0 ? Math.Max(16, Math.Min(48, node.Size)) : 26,
                FontWeight = FontWeights.Bold,
                Foreground = Brushes.White,
                LineHeight = 28,
                Effect = LiquidGlassChrome.CreateTextShadow()
            });
            if (!string.IsNullOrEmpty(unit))
            {
                valRow.Children.Add(new TextBlock
                {
                    Text = unit,
                    FontSize = 12,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = accent,
                    Margin = new Thickness(3, 0, 0, 3),
                    VerticalAlignment = VerticalAlignment.Bottom,
                    Effect = LiquidGlassChrome.CreateTextShadow()
                });
            }
            sp.Children.Add(valRow);
            if (!string.IsNullOrEmpty(label))
            {
                sp.Children.Add(new TextBlock
                {
                    Text = label,
                    FontSize = 10.5,
                    Foreground = UiTheme.BrushHex("#E2E8F0", 215),
                    Margin = new Thickness(0, 2, 0, 0),
                    Effect = LiquidGlassChrome.CreateTextShadow()
                });
            }
            return sp;
        }

        private static UIElement BuildBadge(WidgetNode node, JsonElement state)
        {
            string txt = !string.IsNullOrEmpty(node.Bind)
                ? ResolveBoundText(node.Bind, state)
                : CustomWidgetProtocol.ResolveTemplate(node.Text ?? "", state);
            Brush bg = ParseBrush(node.Bg ?? node.Accent, UiTheme.BrushHex("#38BDF8", 160));
            Brush fg = ParseBrush(node.Color, Brushes.White);

            return new Border
            {
                CornerRadius = new CornerRadius(8),
                Background = bg,
                Padding = new Thickness(7, 2.5, 7, 2.5),
                HorizontalAlignment = HorizontalAlignment.Left,
                VerticalAlignment = VerticalAlignment.Center,
                Child = new TextBlock
                {
                    Text = txt,
                    FontSize = 10.2,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = fg
                }
            };
        }

        private static UIElement BuildProgress(WidgetNode node, JsonElement state)
        {
            double pct = Math.Max(0, Math.Min(100, CustomWidgetProtocol.ResolveNumber(state, node.Bind, node.Value)));
            double barH = node.Height > 0 ? Math.Max(4, Math.Min(18, node.Height)) : 7;
            Brush accent = ParseBrush(node.Accent, UiTheme.BrushHex("#38BDF8"));
            string label = CustomWidgetProtocol.ResolveTemplate(node.Label ?? "", state);

            var sp = new StackPanel { HorizontalAlignment = HorizontalAlignment.Stretch };
            if (!string.IsNullOrEmpty(label))
            {
                sp.Children.Add(new TextBlock
                {
                    Text = label,
                    FontSize = 11,
                    Foreground = UiTheme.BrushHex("#F1F5F9", 230),
                    Margin = new Thickness(0, 0, 0, 4),
                    Effect = LiquidGlassChrome.CreateTextShadow()
                });
            }

            var track = new Grid
            {
                Height = barH,
                ClipToBounds = true
            };
            track.Children.Add(new Border
            {
                CornerRadius = new CornerRadius(barH * 0.5),
                Background = UiTheme.BrushHex("#FFFFFF", 36)
            });

            var fillGrid = new Grid();
            fillGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(Math.Max(0.01, pct), GridUnitType.Star) });
            fillGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(Math.Max(0.01, 100.0 - pct), GridUnitType.Star) });
            var fillBar = new Border
            {
                CornerRadius = new CornerRadius(barH * 0.5),
                Background = accent,
                Visibility = pct <= 0.1 ? Visibility.Collapsed : Visibility.Visible
            };
            Grid.SetColumn(fillBar, 0);
            fillGrid.Children.Add(fillBar);
            track.Children.Add(fillGrid);
            sp.Children.Add(track);
            return sp;
        }

        private static UIElement BuildRing(WidgetNode node, JsonElement state)
        {
            double pct = Math.Max(0, Math.Min(100, CustomWidgetProtocol.ResolveNumber(state, node.Bind, node.Value)));
            double sz = node.Size > 0 ? Math.Max(48, Math.Min(140, node.Size)) : 78;
            double thick = node.Thickness > 0 ? Math.Max(3, Math.Min(14, node.Thickness)) : 6.5;
            Brush accent = ParseBrush(node.Accent, UiTheme.BrushHex("#38BDF8"));

            string center = !string.IsNullOrEmpty(node.BindCenter)
                ? ResolveBoundText(node.BindCenter, state)
                : CustomWidgetProtocol.ResolveTemplate(node.CenterText ?? ((int)Math.Round(pct) + "%"), state);
            string label = CustomWidgetProtocol.ResolveTemplate(node.Label ?? "", state);

            var sp = new StackPanel { HorizontalAlignment = HorizontalAlignment.Center };
            var ringGrid = new Grid { Width = sz, Height = sz };
            ringGrid.Children.Add(new Ellipse
            {
                Stroke = UiTheme.BrushHex("#FFFFFF", 38),
                StrokeThickness = thick
            });
            if (pct > 0.5)
            {
                var arc = new Path
                {
                    Stroke = accent,
                    StrokeThickness = thick,
                    StrokeStartLineCap = PenLineCap.Round,
                    StrokeEndLineCap = PenLineCap.Round,
                    Data = BuildArcGeometry(sz, thick, pct / 100.0)
                };
                ringGrid.Children.Add(arc);
            }
            ringGrid.Children.Add(new TextBlock
            {
                Text = center,
                FontSize = Math.Max(11, sz * 0.21),
                FontWeight = FontWeights.Bold,
                Foreground = Brushes.White,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
                Effect = LiquidGlassChrome.CreateTextShadow()
            });
            sp.Children.Add(ringGrid);

            if (!string.IsNullOrEmpty(label))
            {
                sp.Children.Add(new TextBlock
                {
                    Text = label,
                    FontSize = 10.5,
                    Foreground = UiTheme.BrushHex("#E2E8F0", 215),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    Margin = new Thickness(0, 4, 0, 0),
                    Effect = LiquidGlassChrome.CreateTextShadow()
                });
            }
            return sp;
        }

        private static Geometry BuildArcGeometry(double size, double stroke, double fraction)
        {
            double f = Math.Max(0.001, Math.Min(0.999, fraction));
            double r = Math.Max(4, (size - stroke) * 0.5);
            double cx = size * 0.5;
            double cy = size * 0.5;
            double startAngle = -Math.PI * 0.5;
            double endAngle = startAngle + f * Math.PI * 2.0;

            Point p0 = new Point(cx + r * Math.Cos(startAngle), cy + r * Math.Sin(startAngle));
            Point p1 = new Point(cx + r * Math.Cos(endAngle), cy + r * Math.Sin(endAngle));

            var fig = new PathFigure { StartPoint = p0, IsClosed = false };
            fig.Segments.Add(new ArcSegment(p1, new Size(r, r), 0, f > 0.5, SweepDirection.Clockwise, true));
            var geo = new PathGeometry();
            geo.Figures.Add(fig);
            geo.Freeze();
            return geo;
        }

        private static UIElement BuildSparkline(WidgetNode node, JsonElement state)
        {
            List<double> vals = CustomWidgetProtocol.ResolveNumberArray(state, node.Bind, node.Values);
            double h = node.Height > 0 ? Math.Max(24, Math.Min(120, node.Height)) : 46;
            double w = node.Width > 0 ? Math.Max(80, Math.Min(480, node.Width)) : 240;
            Brush stroke = ParseBrush(node.Accent, UiTheme.BrushHex("#38BDF8"));

            var card = new Border
            {
                Height = h,
                CornerRadius = new CornerRadius(10),
                Background = UiTheme.BrushHex("#FFFFFF", 18),
                Padding = new Thickness(6, 5, 6, 5),
                ClipToBounds = true
            };

            if (vals == null || vals.Count < 2)
            {
                card.Child = new TextBlock
                {
                    Text = "等待采样数据...",
                    FontSize = 10.5,
                    Foreground = UiTheme.BrushHex("#CBD5E1", 180),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                };
                return card;
            }

            double min = double.MaxValue, max = double.MinValue;
            for (int i = 0; i < vals.Count; i++)
            {
                if (vals[i] < min) min = vals[i];
                if (vals[i] > max) max = vals[i];
            }
            if (Math.Abs(max - min) < 1e-4) { min -= 1; max += 1; }

            double innerW = Math.Max(40, w - 12);
            double innerH = Math.Max(16, h - 10);
            var polyPts = new PointCollection();
            var fillPts = new PointCollection();
            fillPts.Add(new Point(0, innerH));
            for (int i = 0; i < vals.Count; i++)
            {
                double x = (double)i / (vals.Count - 1) * innerW;
                double norm = (vals[i] - min) / (max - min);
                double y = innerH - norm * (innerH - 4) - 2;
                var pt = new Point(x, y);
                polyPts.Add(pt);
                fillPts.Add(pt);
            }
            fillPts.Add(new Point(innerW, innerH));

            var canvas = new Canvas { Width = innerW, Height = innerH };
            byte fillA = (byte)Math.Max(15, Math.Min(120, (int)((node.FillOpacity > 0 ? node.FillOpacity : 0.22) * 255)));
            Color baseColor = (stroke is SolidColorBrush scb) ? scb.Color : Color.FromRgb(56, 189, 248);
            var fillBrush = new SolidColorBrush(Color.FromArgb(fillA, baseColor.R, baseColor.G, baseColor.B));
            fillBrush.Freeze();

            canvas.Children.Add(new Polygon { Points = fillPts, Fill = fillBrush });
            canvas.Children.Add(new Polyline
            {
                Points = polyPts,
                Stroke = stroke,
                StrokeThickness = 2.0,
                StrokeLineJoin = PenLineJoin.Round,
                StrokeStartLineCap = PenLineCap.Round,
                StrokeEndLineCap = PenLineCap.Round
            });
            card.Child = new Viewbox { Stretch = Stretch.Fill, Child = canvas };
            return card;
        }

        private static UIElement BuildButton(WidgetNode node, JsonElement state, Action<string, string> onAction, Dictionary<string, TextBox> inputs)
        {
            string label = !string.IsNullOrEmpty(node.Bind)
                ? ResolveBoundText(node.Bind, state)
                : CustomWidgetProtocol.ResolveTemplate(node.Text ?? "操作", state);
            bool solid = string.Equals(node.Variant, "solid", StringComparison.OrdinalIgnoreCase);
            Brush bg = solid
                ? ParseBrush(node.Accent, UiTheme.BrushHex("#0284C7", 215))
                : UiTheme.BrushHex("#FFFFFF", 30);

            var btn = new Button
            {
                Content = label,
                FontSize = 11.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = Brushes.White,
                Background = bg,
                BorderBrush = UiTheme.BrushHex("#FFFFFF", solid ? (byte)80 : (byte)55),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(11, 4, 11, 4),
                Cursor = Cursors.Hand
            };

            // Sleek pill ControlTemplate (avoids ugly Win32 grey Button chrome)
            var template = new ControlTemplate(typeof(Button));
            var borderFactory = new FrameworkElementFactory(typeof(Border));
            borderFactory.SetValue(Border.CornerRadiusProperty, new CornerRadius(10));
            borderFactory.SetBinding(Border.BackgroundProperty, new System.Windows.Data.Binding("Background") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
            borderFactory.SetBinding(Border.BorderBrushProperty, new System.Windows.Data.Binding("BorderBrush") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
            borderFactory.SetBinding(Border.BorderThicknessProperty, new System.Windows.Data.Binding("BorderThickness") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
            borderFactory.SetBinding(Border.PaddingProperty, new System.Windows.Data.Binding("Padding") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
            var cpFactory = new FrameworkElementFactory(typeof(ContentPresenter));
            cpFactory.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cpFactory.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            borderFactory.AppendChild(cpFactory);
            template.VisualTree = borderFactory;
            btn.Template = template;

            string action = CustomWidgetProtocol.ResolveTemplate(node.Action ?? "", state);
            string payloadTemplate = node.Payload ?? "";
            btn.Click += delegate
            {
                if (onAction != null && !string.IsNullOrEmpty(action))
                {
                    string resolvedPayload = ResolveDynamicPayload(payloadTemplate, state, inputs);
                    onAction(action, resolvedPayload);
                }
            };
            return btn;
        }

        private static string ResolveDynamicPayload(string payloadTemplate, JsonElement state, Dictionary<string, TextBox> inputs)
        {
            string raw = (payloadTemplate ?? "").Trim();
            if (raw.StartsWith("@", StringComparison.Ordinal) && raw.Length > 1 && inputs != null)
            {
                string key = raw.Substring(1).Trim();
                if (inputs.TryGetValue(key, out TextBox tb) && tb != null)
                    return tb.Text ?? "";
                if (string.Equals(key, "input", StringComparison.OrdinalIgnoreCase) && inputs.Count > 0)
                {
                    foreach (var anyTb in inputs.Values)
                        if (anyTb != null) return anyTb.Text ?? "";
                }
            }
            return CustomWidgetProtocol.ResolveTemplate(payloadTemplate ?? "", state);
        }

        private static UIElement BuildInput(WidgetNode node, JsonElement state, Action<string, string> onAction, Dictionary<string, TextBox> inputs)
        {
            string initial = !string.IsNullOrEmpty(node.Bind)
                ? ResolveBoundText(node.Bind, state)
                : CustomWidgetProtocol.ResolveTemplate(node.Text ?? "", state);
            string placeholder = CustomWidgetProtocol.ResolveTemplate(node.Placeholder ?? "输入内容后回车...", state);
            string action = CustomWidgetProtocol.ResolveTemplate(node.Action ?? "", state);
            string submitText = CustomWidgetProtocol.ResolveTemplate(node.SubmitText ?? "", state);

            var tb = new TextBox
            {
                Text = initial ?? "",
                FontSize = 12,
                Foreground = Brushes.White,
                CaretBrush = Brushes.White,
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Padding = new Thickness(8, 5, 8, 5),
                VerticalContentAlignment = VerticalAlignment.Center
            };
            RegisterInput(node, tb, inputs);

            var ph = new TextBlock
            {
                Text = placeholder,
                FontSize = 11.5,
                Foreground = UiTheme.BrushHex("#CBD5E1", 150),
                Margin = new Thickness(9, 0, 8, 0),
                VerticalAlignment = VerticalAlignment.Center,
                IsHitTestVisible = false,
                Visibility = string.IsNullOrEmpty(tb.Text) ? Visibility.Visible : Visibility.Collapsed
            };
            tb.TextChanged += delegate { ph.Visibility = string.IsNullOrEmpty(tb.Text) ? Visibility.Visible : Visibility.Collapsed; };

            Action submit = delegate
            {
                if (onAction != null && !string.IsNullOrEmpty(action))
                    onAction(action, tb.Text ?? "");
            };
            tb.PreviewKeyDown += delegate(object s, KeyEventArgs ev)
            {
                if (ev.Key == Key.Enter)
                {
                    ev.Handled = true;
                    submit();
                }
            };

            var inputGrid = new Grid();
            inputGrid.Children.Add(tb);
            inputGrid.Children.Add(ph);

            var boxBorder = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = UiTheme.BrushHex("#0F172A", 125),
                BorderBrush = UiTheme.BrushHex("#FFFFFF", 48),
                BorderThickness = new Thickness(1),
                MinHeight = 30,
                Child = inputGrid
            };

            if (string.IsNullOrEmpty(submitText))
                return boxBorder;

            var dock = new DockPanel();
            var submitBtn = new Button
            {
                Content = submitText,
                FontSize = 11.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = Brushes.White,
                Background = ParseBrush(node.Accent, UiTheme.BrushHex("#0284C7", 220)),
                BorderBrush = UiTheme.BrushHex("#FFFFFF", 75),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 4, 10, 4),
                Margin = new Thickness(6, 0, 0, 0),
                Cursor = Cursors.Hand
            };
            var tpl = new ControlTemplate(typeof(Button));
            var bdf = new FrameworkElementFactory(typeof(Border));
            bdf.SetValue(Border.CornerRadiusProperty, new CornerRadius(9));
            bdf.SetBinding(Border.BackgroundProperty, new System.Windows.Data.Binding("Background") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
            bdf.SetBinding(Border.BorderBrushProperty, new System.Windows.Data.Binding("BorderBrush") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
            bdf.SetBinding(Border.BorderThicknessProperty, new System.Windows.Data.Binding("BorderThickness") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
            bdf.SetBinding(Border.PaddingProperty, new System.Windows.Data.Binding("Padding") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
            var cpf = new FrameworkElementFactory(typeof(ContentPresenter));
            cpf.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cpf.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            bdf.AppendChild(cpf);
            tpl.VisualTree = bdf;
            submitBtn.Template = tpl;
            submitBtn.Click += delegate { submit(); };
            DockPanel.SetDock(submitBtn, Dock.Right);
            dock.Children.Add(submitBtn);
            dock.Children.Add(boxBorder);
            return dock;
        }

        private static UIElement BuildTextArea(WidgetNode node, JsonElement state, Action<string, string> onAction, Dictionary<string, TextBox> inputs)
        {
            string initial = !string.IsNullOrEmpty(node.Bind)
                ? ResolveBoundText(node.Bind, state)
                : CustomWidgetProtocol.ResolveTemplate(node.Text ?? "", state);
            string placeholder = CustomWidgetProtocol.ResolveTemplate(node.Placeholder ?? "点击此处记录笔记，自动保存...", state);
            string action = CustomWidgetProtocol.ResolveTemplate(node.Action ?? "", state);
            double h = node.Height > 0 ? Math.Max(60, Math.Min(360, node.Height)) : 120;

            string lastCommitted = initial ?? "";
            var tb = new TextBox
            {
                Text = lastCommitted,
                FontSize = node.Size > 0 ? Math.Max(10, Math.Min(22, node.Size)) : 12.2,
                Foreground = Brushes.White,
                CaretBrush = Brushes.White,
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                AcceptsReturn = true,
                TextWrapping = TextWrapping.Wrap,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                Padding = new Thickness(9, 7, 9, 7),
                Height = h
            };
            RegisterInput(node, tb, inputs);

            var ph = new TextBlock
            {
                Text = placeholder,
                FontSize = 11.5,
                Foreground = UiTheme.BrushHex("#CBD5E1", 150),
                Margin = new Thickness(11, 8, 11, 0),
                TextWrapping = TextWrapping.Wrap,
                IsHitTestVisible = false,
                Visibility = string.IsNullOrEmpty(tb.Text) ? Visibility.Visible : Visibility.Collapsed
            };
            tb.TextChanged += delegate { ph.Visibility = string.IsNullOrEmpty(tb.Text) ? Visibility.Visible : Visibility.Collapsed; };
            tb.LostFocus += delegate
            {
                string cur = tb.Text ?? "";
                if (onAction != null && !string.IsNullOrEmpty(action) && !string.Equals(cur, lastCommitted, StringComparison.Ordinal))
                {
                    lastCommitted = cur;
                    onAction(action, cur);
                }
            };

            var areaGrid = new Grid();
            areaGrid.Children.Add(tb);
            areaGrid.Children.Add(ph);

            return new Border
            {
                CornerRadius = new CornerRadius(11),
                Background = UiTheme.BrushHex("#0F172A", 120),
                BorderBrush = UiTheme.BrushHex("#FFFFFF", 46),
                BorderThickness = new Thickness(1),
                Child = areaGrid
            };
        }

        private static void RegisterInput(WidgetNode node, TextBox tb, Dictionary<string, TextBox> inputs)
        {
            if (inputs == null || tb == null) return;
            string key = !string.IsNullOrWhiteSpace(node.Name)
                ? node.Name.Trim()
                : (!string.IsNullOrWhiteSpace(node.Bind) ? node.Bind.Trim() : "input");
            inputs[key] = tb;
            if (!inputs.ContainsKey("input")) inputs["input"] = tb;
        }

        private static UIElement BuildList(WidgetNode node, JsonElement state, Action<string, string> onAction)
        {
            int maxItems = node.MaxItems > 0 ? Math.Min(12, node.MaxItems) : 5;
            var stack = new StackPanel();
            JsonElement arr = default;
            bool hasArr = !string.IsNullOrEmpty(node.Bind) && CustomWidgetProtocol.TryResolvePath(state, node.Bind, out arr) && arr.ValueKind == JsonValueKind.Array;

            if (!hasArr || arr.GetArrayLength() == 0)
            {
                stack.Children.Add(new TextBlock
                {
                    Text = string.IsNullOrEmpty(node.EmptyText) ? "暂无条目" : node.EmptyText,
                    FontSize = 11.5,
                    Foreground = UiTheme.BrushHex("#CBD5E1", 190),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    Margin = new Thickness(0, 8, 0, 8)
                });
                return stack;
            }

            int count = 0;
            foreach (JsonElement item in arr.EnumerateArray())
            {
                if (count >= maxItems) break;
                count++;
                if (item.ValueKind != JsonValueKind.Object) continue;

                string title = item.TryGetProperty("title", out JsonElement tEl) ? CustomWidgetProtocol.ElementToDisplayString(tEl) : "";
                string sub = item.TryGetProperty("subtitle", out JsonElement sEl) ? CustomWidgetProtocol.ElementToDisplayString(sEl) : "";
                string badge = item.TryGetProperty("badge", out JsonElement bEl) ? CustomWidgetProtocol.ElementToDisplayString(bEl) : "";
                string action = item.TryGetProperty("action", out JsonElement aEl) ? CustomWidgetProtocol.ElementToDisplayString(aEl) : "";
                if (string.IsNullOrEmpty(action) && !string.IsNullOrEmpty(node.Action))
                    action = CustomWidgetProtocol.ResolveTemplate(node.Action, state);
                string payload = item.TryGetProperty("payload", out JsonElement pEl) ? CustomWidgetProtocol.ElementToDisplayString(pEl) : "";

                var rowBtn = new Button
                {
                    Background = UiTheme.BrushHex("#FFFFFF", 20),
                    BorderBrush = UiTheme.BrushHex("#FFFFFF", 30),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(9, 5, 9, 5),
                    Margin = new Thickness(0, 0, 0, 4),
                    Cursor = !string.IsNullOrEmpty(action) ? Cursors.Hand : Cursors.Arrow,
                    HorizontalContentAlignment = HorizontalAlignment.Stretch
                };

                var template = new ControlTemplate(typeof(Button));
                var bdFact = new FrameworkElementFactory(typeof(Border));
                bdFact.SetValue(Border.CornerRadiusProperty, new CornerRadius(9));
                bdFact.SetBinding(Border.BackgroundProperty, new System.Windows.Data.Binding("Background") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
                bdFact.SetBinding(Border.BorderBrushProperty, new System.Windows.Data.Binding("BorderBrush") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
                bdFact.SetBinding(Border.BorderThicknessProperty, new System.Windows.Data.Binding("BorderThickness") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
                bdFact.SetBinding(Border.PaddingProperty, new System.Windows.Data.Binding("Padding") { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent });
                var cpFact = new FrameworkElementFactory(typeof(ContentPresenter));
                bdFact.AppendChild(cpFact);
                template.VisualTree = bdFact;
                rowBtn.Template = template;

                var dp = new DockPanel();
                if (!string.IsNullOrEmpty(badge))
                {
                    var bPill = new Border
                    {
                        CornerRadius = new CornerRadius(6),
                        Background = UiTheme.BrushHex("#FFFFFF", 34),
                        Padding = new Thickness(6, 1.5, 6, 1.5),
                        VerticalAlignment = VerticalAlignment.Center,
                        Margin = new Thickness(6, 0, 0, 0),
                        Child = new TextBlock { Text = badge, FontSize = 9.8, FontWeight = FontWeights.SemiBold, Foreground = Brushes.White }
                    };
                    DockPanel.SetDock(bPill, Dock.Right);
                    dp.Children.Add(bPill);
                }

                var infoSp = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
                infoSp.Children.Add(new TextBlock
                {
                    Text = title,
                    FontSize = 11.8,
                    FontWeight = FontWeights.Medium,
                    Foreground = Brushes.White,
                    TextTrimming = TextTrimming.CharacterEllipsis,
                    Effect = LiquidGlassChrome.CreateTextShadow()
                });
                if (!string.IsNullOrEmpty(sub))
                {
                    infoSp.Children.Add(new TextBlock
                    {
                        Text = sub,
                        FontSize = 10,
                        Foreground = UiTheme.BrushHex("#CBD5E1", 200),
                        TextTrimming = TextTrimming.CharacterEllipsis
                    });
                }
                dp.Children.Add(infoSp);
                rowBtn.Content = dp;

                if (!string.IsNullOrEmpty(action))
                {
                    rowBtn.Click += delegate
                    {
                        if (onAction != null) onAction(action, payload);
                    };
                }
                stack.Children.Add(rowBtn);
            }
            return stack;
        }

        private static string ResolveBoundText(string bindPath, JsonElement state)
        {
            if (CustomWidgetProtocol.TryResolvePath(state, bindPath, out JsonElement el))
                return CustomWidgetProtocol.ElementToDisplayString(el);
            return "";
        }

        private static void ApplyAlign(StackPanel sp, string align, Orientation orientation)
        {
            string a = (align ?? "").Trim().ToLowerInvariant();
            if (a == "center")
            {
                if (orientation == Orientation.Horizontal) sp.VerticalAlignment = VerticalAlignment.Center;
                else sp.HorizontalAlignment = HorizontalAlignment.Center;
            }
            else if (a == "end")
            {
                if (orientation == Orientation.Horizontal) sp.VerticalAlignment = VerticalAlignment.Bottom;
                else sp.HorizontalAlignment = HorizontalAlignment.Right;
            }
        }

        private static FontWeight ParseWeight(string weight)
        {
            string w = (weight ?? "").Trim().ToLowerInvariant();
            if (w == "bold") return FontWeights.Bold;
            if (w == "semibold") return FontWeights.SemiBold;
            if (w == "medium") return FontWeights.Medium;
            return FontWeights.Normal;
        }

        private static Brush ParseBrush(string hex, Brush fallback)
        {
            if (string.IsNullOrWhiteSpace(hex)) return fallback;
            try
            {
                string s = hex.Trim();
                if (!s.StartsWith("#", StringComparison.Ordinal)) s = "#" + s;
                var conv = (Color)ColorConverter.ConvertFromString(s);
                var br = new SolidColorBrush(conv);
                br.Freeze();
                return br;
            }
            catch
            {
                return fallback;
            }
        }
    }
}
