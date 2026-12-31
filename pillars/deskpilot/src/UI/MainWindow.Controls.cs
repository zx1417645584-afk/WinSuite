using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;

namespace DeskPilot
{
    public partial class MainWindow
    {

        private void ApplyGlassTheme()
        {
            string mode = GlassMode;
            bool day = UiTheme.IsDay(mode);
            UiTheme.ApplyGlassControlStyles(this, mode);
            Foreground = UiTheme.FgPrimary(mode);

            if (_shellShadowLayer != null)
            {
                _shellShadowLayer.Background = UiTheme.IsTranslucentDark(mode) ? UiTheme.BrushHex("#0E1118", 76) : UiTheme.ShellWash(mode);
                _shellShadowLayer.Effect = UiTheme.WindowShadowFor(mode);
            }
            if (_shellOuter != null)
            {
                _shellOuter.Background = UiTheme.ShellWash(mode);
                _shellOuter.BorderBrush = UiTheme.GlassRimHighlight(mode);
            }
            if (_shellSheen != null) _shellSheen.Background = UiTheme.JadeTopDomeSheen(mode);
            if (_topBar != null) _topBar.Background = Brushes.Transparent;
            if (_pillNavBar != null)
            {
                _pillNavBar.Background = day
                    ? UiTheme.BrushHex("#E6E7EC")
                    : (UiTheme.IsTranslucentDark(mode) ? UiTheme.BrushHex("#161B26", 178) : UiTheme.BrushHex("#161B22"));
                _pillNavBar.BorderBrush = day ? UiTheme.BrushHex("#D5D7DF") : UiTheme.BrushHex("#FFFFFF", 30);
            }
            if (_contentHost != null) _contentHost.Background = Brushes.Transparent;
            if (_statusBorder != null) _statusBorder.Background = Brushes.Transparent;
            if (_brandTitleText != null) { _brandTitleText.Foreground = UiTheme.FgSecondary(mode); _brandTitleText.Effect = null; }
            if (_headerStatsText != null) { _headerStatsText.Foreground = UiTheme.FgMuted(mode); _headerStatsText.Effect = null; }
            if (_statusBarText != null) { _statusBarText.Foreground = UiTheme.FgMuted(mode); _statusBarText.Effect = null; }
            if (_searchWrap != null)
            {
                _searchWrap.Background = day
                    ? UiTheme.BrushHex("#FFFFFF")
                    : (UiTheme.IsTranslucentDark(mode) ? UiTheme.BrushHex("#171A24", 180) : UiTheme.BrushHex("#171A21"));
                _searchWrap.BorderBrush = day ? UiTheme.BrushHex("#E1E1E6") : UiTheme.BrushHex("#FFFFFF", 22);
            }
            if (_searchBox != null)
            {
                _searchBox.Foreground = UiTheme.FgPrimary(mode);
                _searchBox.CaretBrush = UiTheme.FgAccent(mode);
            }
            Brush winFg = UiTheme.FgSecondary(mode);
            Action<Button, string> syncChromeIcon = delegate(Button b, string geomOverride)
            {
                if (b == null) return;
                b.Foreground = winFg;
                string g = !string.IsNullOrEmpty(geomOverride) ? geomOverride : (b.Tag as string);
                if (!string.IsNullOrEmpty(g)) b.Content = BuildChromePathIcon(g, winFg);
            };
            syncChromeIcon(_glassModeBtn, GetThemeIconGeometry(mode));
            syncChromeIcon(_winRefreshBtn, null);
            syncChromeIcon(_winExitBtn, null);
            syncChromeIcon(_winMinBtn, null);
            syncChromeIcon(_winMaxBtn, null);
            syncChromeIcon(_winHideBtn, null);
            actionTemplates.Clear();
        }

        private static void AddLiveSliderRow(
            StackPanel parent,
            string label,
            double min,
            double max,
            double step,
            double currentValue,
            Func<double, string> formatter,
            Action<double> onLiveChange,
            Action onCommit)
        {
            double clamped = Math.Max(min, Math.Min(max, currentValue));
            var g = new Grid { Margin = new Thickness(0, 3, 0, 5) };
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(108) });
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(58) });

            var lbl = new TextBlock
            {
                Text = label,
                Foreground = UiTheme.BrushHex("#CBD5E1"),
                FontSize = 11.5,
                VerticalAlignment = VerticalAlignment.Center
            };
            Grid.SetColumn(lbl, 0);
            g.Children.Add(lbl);

            var valTxt = new TextBlock
            {
                Text = formatter(clamped),
                Foreground = UiTheme.BrushHex("#7DD3FC"),
                FontSize = 11.5,
                FontWeight = FontWeights.SemiBold,
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Center
            };
            Grid.SetColumn(valTxt, 2);
            g.Children.Add(valTxt);

            var slider = new Slider
            {
                Minimum = min,
                Maximum = max,
                Value = clamped,
                TickFrequency = step,
                IsSnapToTickEnabled = true,
                SmallChange = step,
                LargeChange = step * 5,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(4, 0, 6, 0),
                Cursor = Cursors.Hand
            };
            slider.ValueChanged += delegate(object s, RoutedPropertyChangedEventArgs<double> ev)
            {
                valTxt.Text = formatter(ev.NewValue);
                if (onLiveChange != null) onLiveChange(ev.NewValue);
            };
            slider.PreviewMouseUp += delegate { if (onCommit != null) onCommit(); };
            slider.KeyUp += delegate { if (onCommit != null) onCommit(); };
            Grid.SetColumn(slider, 1);
            g.Children.Add(slider);

            parent.Children.Add(g);
        }

        private TextBox MakeInputRow(StackPanel parent, string label, string value)
        {
            var g = new Grid { Margin = new Thickness(0, 0, 0, 6) };
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(140) });
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            g.Children.Add(new TextBlock { Text = label, Foreground = UiTheme.BrushHex("#94A3B8"), FontSize = 12, VerticalAlignment = VerticalAlignment.Center });
            var tb = new TextBox
            {
                Text = value ?? "",
                Background = UiTheme.BrushHex("#081324", 125),
                Foreground = Brushes.White,
                CaretBrush = Brushes.White,
                BorderBrush = UiTheme.BrushHex("#FFFFFF", 28),
                Padding = new Thickness(8, 4, 8, 4),
                FontSize = 12
            };
            Grid.SetColumn(tb, 1);
            g.Children.Add(tb);
            parent.Children.Add(g);
            return tb;
        }

        private IEnumerable<DesktopItem> FilterBySearch(IEnumerable<DesktopItem> src)
        {
            if (string.IsNullOrEmpty(_searchQuery)) return src;
            return src.Where(i =>
                i.Name.IndexOf(_searchQuery, StringComparison.OrdinalIgnoreCase) >= 0 ||
                (i.ShortcutTarget != null && i.ShortcutTarget.IndexOf(_searchQuery, StringComparison.OrdinalIgnoreCase) >= 0));
        }

        private FrameworkElement BuildSmallItemIcon(DesktopItem item, double size)
        {
            if (item.Kind == "directory")
            {
                return new Border
                {
                    Width = size, Height = size, CornerRadius = new CornerRadius(7),
                    Background = UiTheme.BrushHex("#F59E0B", 40),
                    Child = new TextBlock { Text = "📁", FontSize = size * 0.55, HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center }
                };
            }
            var bd = new Border
            {
                Width = size, Height = size, CornerRadius = new CornerRadius(7),
                Background = UiTheme.BrushHex("#FFFFFF", 16), ClipToBounds = true
            };
            var img = new Image { Stretch = item.HasThumbnail ? Stretch.UniformToFill : Stretch.Uniform, Width = size - 4, Height = size - 4 };
            BitmapSource cached = IconService.TryGetCached(item);
            if (cached != null) img.Source = cached;
            else
            {
                IconService.GetVisualAsync(item).ContinueWith(delegate(Task<BitmapSource> t)
                {
                    if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                        Dispatcher.BeginInvoke(new Action(delegate { img.Source = t.Result; }));
                });
            }
            bd.Child = img;
            return bd;
        }

        /// <summary>
        /// Automatically harmonizes light-on-dark typography & inputs across ALL 7 tabs for Daytime White-Jade mode
        /// while preserving crisp white text inside jewel-toned buttons, badges, and over the wallpaper blueprint!
        /// </summary>
        private static void HarmonizeDayModeTree(DependencyObject node)
        {
            if (node == null) return;
            var fe = node as FrameworkElement;
            if (fe != null && fe.Tag is string && ((string)fe.Tag == "KeepOverWallpaper" || (string)fe.Tag == "ColoredButton"))
                return;

            var bd = node as Border;
            if (bd != null && bd.Background is SolidColorBrush)
            {
                Color c = ((SolidColorBrush)bd.Background).Color;
                if (c.A >= 140 && (c.R + c.G + c.B) < 220)
                {
                    if (c.R > c.B + 30)
                    {
                        bd.Background = UiTheme.BrushHex("#FEF3C7", 215);
                        bd.BorderBrush = UiTheme.BrushHex("#F59E0B", 180);
                    }
                    else if (c.B > c.R + 20)
                    {
                        bd.Background = UiTheme.BrushHex("#EDE9FE", 225);
                        bd.BorderBrush = UiTheme.BrushHex("#8B5CF6", 170);
                    }
                    else
                    {
                        return;
                    }
                }
            }

            if (node is Button) return;

            var tb = node as TextBlock;
            if (tb != null)
            {
                tb.Effect = null;
                var scb = tb.Foreground as SolidColorBrush;
                if (scb != null)
                {
                    Color c = scb.Color;
                    double luma = 0.299 * c.R + 0.587 * c.G + 0.114 * c.B;
                    if (luma >= 150)
                    {
                        if (c.B > c.R + 35 && c.G > c.R + 15) tb.Foreground = UiTheme.BrushHex("#0369A1");
                        else if (c.G > c.R + 30 && c.G > c.B) tb.Foreground = UiTheme.BrushHex("#047857");
                        else if (c.R > c.B + 40 && c.G > c.B + 20) tb.Foreground = UiTheme.BrushHex("#B45309");
                        else if (c.B > c.G + 20 && c.R > c.G) tb.Foreground = UiTheme.BrushHex("#6D28D9");
                        else if (luma >= 220) tb.Foreground = UiTheme.BrushHex("#0F243A");
                        else tb.Foreground = UiTheme.BrushHex("#42607D");
                    }
                }
                return;
            }

            var tbox = node as TextBox;
            if (tbox != null)
            {
                tbox.Background = UiTheme.BrushHex("#FFFFFF", 210);
                tbox.Foreground = UiTheme.BrushHex("#0F243A");
                tbox.CaretBrush = UiTheme.BrushHex("#0284C7");
                tbox.BorderBrush = UiTheme.BrushHex("#6489A8", 130);
                return;
            }

            var chk = node as CheckBox;
            if (chk != null)
            {
                chk.Foreground = UiTheme.BrushHex("#0F243A");
            }

            foreach (object child in LogicalTreeHelper.GetChildren(node))
            {
                var dep = child as DependencyObject;
                if (dep != null) HarmonizeDayModeTree(dep);
            }
        }

        private static int CountEnabledWidgets(DesktopWidgetsConfig w, DesktopOrganizerConfig org = null)
        {
            int n = 0;
            if (w != null)
            {
                if (w.ClockEnabled) n++;
                if (w.CalendarEnabled) n++;
                if (w.WeatherEnabled) n++;
                if (w.TodoEnabled) n++;
                if (w.AlmanacEnabled) n++;
                if (w.PerfEnabled) n++;
                if (w.MediaEnabled) n++;
                if (w.SpectrumEnabled) n++;
                if (w.PomodoroEnabled) n++;
                if (w.PhotoEnabled) n++;
                if (w.CountdownEnabled) n++;
                if (w.NoteEnabled) n++;
            }
            if (org != null && org.Enabled) n++;
            return n;
        }

        private Border MakeLumeSwitch(bool isOn, Action<bool> onChanged)
        {
            Action<bool> dummy;
            return MakeLumeSwitch(isOn, onChanged, out dummy);
        }

        /// <summary>
        /// Zero-lag Lume-style pill toggle switch (38x20 rounded capsule) with in-place state sync (NO tab rebuild!).
        /// </summary>
        private Border MakeLumeSwitch(bool isOn, Action<bool> onChanged, out Action<bool> setVisualState)
        {
            bool day = UiTheme.IsDay(GlassMode);
            bool state = isOn;
            var track = new Border
            {
                Width = 38,
                Height = 20,
                CornerRadius = new CornerRadius(10),
                Background = state ? UiTheme.AccentSolid(GlassMode) : (day ? UiTheme.BrushHex("#D2D2D8") : UiTheme.BrushHex("#383C45")),
                Padding = new Thickness(3),
                Cursor = Cursors.Hand,
                VerticalAlignment = VerticalAlignment.Center,
                Tag = "ColoredButton"
            };
            var knob = new Ellipse
            {
                Width = 14,
                Height = 14,
                Fill = state ? Brushes.White : (day ? Brushes.White : UiTheme.BrushHex("#B1B7C2")),
                HorizontalAlignment = state ? HorizontalAlignment.Right : HorizontalAlignment.Left,
                VerticalAlignment = VerticalAlignment.Center
            };
            track.Child = knob;

            Action<bool> applyVisual = delegate(bool next)
            {
                state = next;
                track.Background = state ? UiTheme.AccentSolid(GlassMode) : (day ? UiTheme.BrushHex("#D2D2D8") : UiTheme.BrushHex("#383C45"));
                knob.Fill = state ? Brushes.White : (day ? Brushes.White : UiTheme.BrushHex("#B1B7C2"));
                knob.HorizontalAlignment = state ? HorizontalAlignment.Right : HorizontalAlignment.Left;
            };
            setVisualState = applyVisual;

            track.MouseLeftButtonDown += delegate(object s, MouseButtonEventArgs ev)
            {
                ev.Handled = true;
                applyVisual(!state);
                if (onChanged != null) onChanged(state);
            };
            // CRITICAL: prevent MouseLeftButtonUp from bubbling to parent LaunchCard and toggling it right back off!
            track.MouseLeftButtonUp += delegate(object s, MouseButtonEventArgs ev)
            {
                ev.Handled = true;
            };
            return track;
        }

        private readonly Dictionary<string, ControlTemplate> actionTemplates = new Dictionary<string, ControlTemplate>();
        private Button MakeActionBtn(string text, string bgHex, string fgHex, Action onClick)
        {
            bool day = UiTheme.IsDay(GlassMode);
            bool isNeutral = bgHex.Equals("#1E293B", StringComparison.OrdinalIgnoreCase);
            bool isPrimaryBlue = bgHex.Equals("#0284C7", StringComparison.OrdinalIgnoreCase)
                || bgHex.Equals("#0369A1", StringComparison.OrdinalIgnoreCase)
                || bgHex.Equals("#0EA5E9", StringComparison.OrdinalIgnoreCase)
                || bgHex.Equals("#2563EB", StringComparison.OrdinalIgnoreCase);
            bool isSoftDanger = bgHex.Equals("#991B1B", StringComparison.OrdinalIgnoreCase)
                || bgHex.Equals("#7F1D1D", StringComparison.OrdinalIgnoreCase);
            bool isSoftTeal = bgHex.Equals("#0F766E", StringComparison.OrdinalIgnoreCase)
                || bgHex.Equals("#0D9488", StringComparison.OrdinalIgnoreCase);
            bool isSoftEmerald = bgHex.Equals("#059669", StringComparison.OrdinalIgnoreCase)
                || bgHex.Equals("#047857", StringComparison.OrdinalIgnoreCase);
            bool isSoftViolet = bgHex.Equals("#7C3AED", StringComparison.OrdinalIgnoreCase);

            Brush domeBg, hoverBg, fgBrush, bevelRim;
            bool hasBorder = false;
            string semanticKey = bgHex;
            if (isNeutral)
            {
                domeBg = UiTheme.ControlBg(GlassMode);
                hoverBg = UiTheme.ControlHoverBg(GlassMode);
                fgBrush = UiTheme.FgPrimary(GlassMode);
                bevelRim = UiTheme.DividerBrush(GlassMode);
                hasBorder = true;
                semanticKey = "neutral";
            }
            else if (isPrimaryBlue)
            {
                string primaryHex = day ? "#0A84FF" : "#5B7BEA";
                string primaryHoverHex = day ? "#0071E3" : "#6D8BF4";
                domeBg = UiTheme.BrushHex(primaryHex);
                hoverBg = UiTheme.BrushHex(primaryHoverHex);
                fgBrush = Brushes.White;
                bevelRim = Brushes.Transparent;
                semanticKey = "primary";
            }
            else if (isSoftDanger)
            {
                domeBg = day ? UiTheme.BrushHex("#FEE2E2") : UiTheme.BrushHex("#2C1A1E");
                hoverBg = day ? UiTheme.BrushHex("#FECACA") : UiTheme.BrushHex("#7F1D1D");
                fgBrush = day ? UiTheme.BrushHex("#B91C1C") : UiTheme.BrushHex("#FCA5A5");
                bevelRim = day ? UiTheme.BrushHex("#FCA5A5") : UiTheme.BrushHex("#EF4444", 72);
                hasBorder = true;
                semanticKey = "danger";
            }
            else if (isSoftTeal)
            {
                domeBg = day ? UiTheme.BrushHex("#E0F2FE") : UiTheme.BrushHex("#1A2636");
                hoverBg = day ? UiTheme.BrushHex("#BAE6FD") : UiTheme.BrushHex("#24364E");
                fgBrush = day ? UiTheme.BrushHex("#0369A1") : UiTheme.BrushHex("#7DD3FC");
                bevelRim = day ? UiTheme.BrushHex("#7DD3FC") : UiTheme.BrushHex("#38BDF8", 72);
                hasBorder = true;
                semanticKey = "teal";
            }
            else if (isSoftEmerald)
            {
                domeBg = day ? UiTheme.BrushHex("#16A34A") : UiTheme.BrushHex("#1E7A56");
                hoverBg = day ? UiTheme.BrushHex("#15803D") : UiTheme.BrushHex("#249368");
                fgBrush = Brushes.White;
                bevelRim = Brushes.Transparent;
                semanticKey = "emerald";
            }
            else if (isSoftViolet)
            {
                domeBg = day ? UiTheme.BrushHex("#EDE9FE") : UiTheme.BrushHex("#231F36");
                hoverBg = day ? UiTheme.BrushHex("#DDD6FE") : UiTheme.BrushHex("#30294C");
                fgBrush = day ? UiTheme.BrushHex("#6D28D9") : UiTheme.BrushHex("#C4B5FD");
                bevelRim = day ? UiTheme.BrushHex("#C4B5FD") : UiTheme.BrushHex("#8B5CF6", 76);
                hasBorder = true;
                semanticKey = "violet";
            }
            else
            {
                Color baseCol = UiTheme.ParseHex(bgHex, 255);
                Color hoverCol = Color.FromArgb(
                    255,
                    (byte)Math.Min(255, baseCol.R + 18),
                    (byte)Math.Min(255, baseCol.G + 18),
                    (byte)Math.Min(255, baseCol.B + 22));
                var b1 = new SolidColorBrush(baseCol); b1.Freeze();
                var b2 = new SolidColorBrush(hoverCol); b2.Freeze();
                domeBg = b1;
                hoverBg = b2;
                fgBrush = UiTheme.BrushHex(fgHex);
                bevelRim = Brushes.Transparent;
            }

            var btn = new Button
            {
                Content = text,
                Background = domeBg,
                Foreground = fgBrush,
                BorderBrush = bevelRim,
                BorderThickness = new Thickness(hasBorder ? 1 : 0),
                Padding = new Thickness(11, 5, 11, 5),
                Margin = new Thickness(0, 0, 6, 0),
                FontSize = 11.5,
                FontWeight = FontWeights.SemiBold,
                Cursor = Cursors.Hand,
                Tag = "ColoredButton"
            };
            string templateKey = (day ? "day" : "night") + "|" + semanticKey;
            ControlTemplate tpl;
            if (!actionTemplates.TryGetValue(templateKey, out tpl))
            {
                tpl = new ControlTemplate(typeof(Button));
                var bd = new FrameworkElementFactory(typeof(Border));
                bd.Name = "bd";
                bd.SetValue(Border.CornerRadiusProperty, new CornerRadius(8));
                bd.SetValue(Border.BackgroundProperty, new TemplateBindingExtension(Button.BackgroundProperty));
                bd.SetValue(Border.BorderBrushProperty, new TemplateBindingExtension(Button.BorderBrushProperty));
                bd.SetValue(Border.BorderThicknessProperty, new TemplateBindingExtension(Button.BorderThicknessProperty));
                bd.SetValue(Border.PaddingProperty, new TemplateBindingExtension(Button.PaddingProperty));
                var cp = new FrameworkElementFactory(typeof(ContentPresenter));
                cp.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
                cp.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
                bd.AppendChild(cp);
                tpl.VisualTree = bd;
                var hover = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true };
                hover.Setters.Add(new Setter(Border.BackgroundProperty, hoverBg, "bd"));
                if (isNeutral)
                    hover.Setters.Add(new Setter(Border.BorderBrushProperty, UiTheme.AccentSolid(GlassMode), "bd"));
                tpl.Triggers.Add(hover);
                actionTemplates[templateKey] = tpl;
            }
            btn.Template = tpl;
            btn.Click += delegate { if (onClick != null) onClick(); };
            return btn;
        }

        private Button MakeTinyBtn(string text, Action onClick)
        {
            var b = new Button
            {
                Content = text,
                Width = 24,
                Height = 24,
                Background = UiTheme.ControlBg(GlassMode),
                Foreground = UiTheme.FgPrimary(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                FontSize = 12,
                FontWeight = FontWeights.Bold,
                Cursor = Cursors.Hand,
                Tag = "ColoredButton"
            };
            var tpl = new ControlTemplate(typeof(Button));
            var bd = new FrameworkElementFactory(typeof(Border));
            bd.Name = "bd";
            bd.SetValue(Border.CornerRadiusProperty, new CornerRadius(12));
            bd.SetValue(Border.BackgroundProperty, new TemplateBindingExtension(Button.BackgroundProperty));
            bd.SetValue(Border.BorderBrushProperty, new TemplateBindingExtension(Button.BorderBrushProperty));
            bd.SetValue(Border.BorderThicknessProperty, new TemplateBindingExtension(Button.BorderThicknessProperty));
            var cp = new FrameworkElementFactory(typeof(ContentPresenter));
            cp.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cp.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            bd.AppendChild(cp);
            tpl.VisualTree = bd;
            var hover = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true };
            hover.Setters.Add(new Setter(Border.BackgroundProperty, UiTheme.AccentSolid(GlassMode), "bd"));
            hover.Setters.Add(new Setter(Control.ForegroundProperty, Brushes.White));
            tpl.Triggers.Add(hover);
            b.Template = tpl;
            b.Click += delegate { if (onClick != null) onClick(); };
            return b;
        }
    }
}
