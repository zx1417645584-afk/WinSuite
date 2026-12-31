using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;


namespace DeskPilot
{
    public partial class MainWindow
    {
        // =========================================================================
        // REUSABLE HCI DESIGN SYSTEM COMPONENTS FOR SETTINGS 2.0
        // =========================================================================

        private static System.Windows.Shapes.Path BuildSettingsVectorIcon(string geom, double size, Brush stroke)
        {
            return new System.Windows.Shapes.Path
            {
                Data = Geometry.Parse(geom),
                Width = size,
                Height = size,
                Stretch = Stretch.Uniform,
                Stroke = stroke,
                StrokeThickness = 1.45,
                StrokeStartLineCap = PenLineCap.Round,
                StrokeEndLineCap = PenLineCap.Round,
                StrokeLineJoin = PenLineJoin.Round,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
                SnapsToDevicePixels = true
            };
        }

        private Border BuildSettingsHero(
            string groupLabel,
            string title,
            string subtitle,
            string iconGeom,
            string accentHex,
            bool? isEnabled,
            Action<bool> onMasterToggle,
            UIElement[] rightActions = null)
        {
            bool day = UiTheme.IsDay(GlassMode);
            var hero = new Border
            {
                CornerRadius = new CornerRadius(16),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = (isEnabled == true)
                    ? UiTheme.BrushHex(accentHex, day ? (byte)95 : (byte)80)
                    : UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(18, 16, 18, 16),
                Margin = new Thickness(0, 0, 0, 14)
            };

            var topDock = new DockPanel();

            // Right control cluster: primary switch + secondary action buttons
            var rightWrap = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(12, 0, 0, 0)
            };
            if (rightActions != null)
            {
                foreach (UIElement act in rightActions)
                {
                    if (act != null) rightWrap.Children.Add(act);
                }
            }
            if (isEnabled.HasValue && onMasterToggle != null)
            {
                var swWrap = new Border
                {
                    CornerRadius = new CornerRadius(12),
                    Background = day ? UiTheme.BrushHex("#F4F6FA") : UiTheme.BrushHex("#FFFFFF", 10),
                    BorderBrush = UiTheme.DividerBrush(GlassMode),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(10, 6, 10, 6),
                    Margin = new Thickness(4, 0, 0, 0),
                    VerticalAlignment = VerticalAlignment.Center
                };
                var swRow = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
                swRow.Children.Add(new TextBlock
                {
                    Text = isEnabled.Value ? "已启用" : "未启用",
                    FontSize = 11.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = isEnabled.Value ? UiTheme.FgSuccess(GlassMode) : UiTheme.FgMuted(GlassMode),
                    VerticalAlignment = VerticalAlignment.Center,
                    Margin = new Thickness(0, 0, 8, 0)
                });
                swRow.Children.Add(MakeLumeSwitch(isEnabled.Value, onMasterToggle));
                swWrap.Child = swRow;
                rightWrap.Children.Add(swWrap);
            }
            DockPanel.SetDock(rightWrap, Dock.Right);
            topDock.Children.Add(rightWrap);

            // Left identity badge + breadcrumb + bold title + subtitle
            var leftDock = new DockPanel { VerticalAlignment = VerticalAlignment.Center };
            var iconBadge = new Border
            {
                Width = 44,
                Height = 44,
                CornerRadius = new CornerRadius(12),
                Background = UiTheme.BrushHex(accentHex, day ? (byte)28 : (byte)42),
                BorderBrush = UiTheme.BrushHex(accentHex, day ? (byte)70 : (byte)90),
                BorderThickness = new Thickness(1),
                Margin = new Thickness(0, 0, 14, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Child = BuildSettingsVectorIcon(iconGeom, 20, UiTheme.BrushHex(accentHex))
            };
            DockPanel.SetDock(iconBadge, Dock.Left);
            leftDock.Children.Add(iconBadge);

            var titleStack = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
            var crumbRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 2) };
            crumbRow.Children.Add(new TextBlock
            {
                Text = "设置  ›  " + groupLabel,
                FontSize = 10.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.FgMuted(GlassMode),
                VerticalAlignment = VerticalAlignment.Center
            });
            titleStack.Children.Add(crumbRow);

            var nameRow = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            nameRow.Children.Add(new TextBlock
            {
                Text = title,
                FontSize = 17.5,
                FontWeight = FontWeights.Bold,
                Foreground = UiTheme.FgPrimary(GlassMode),
                VerticalAlignment = VerticalAlignment.Center
            });
            if (isEnabled.HasValue)
            {
                var statusPill = new Border
                {
                    CornerRadius = new CornerRadius(8),
                    Background = isEnabled.Value
                        ? (day ? UiTheme.BrushHex("#DCFCE7") : UiTheme.BrushHex("#22C55E", 34))
                        : (day ? UiTheme.BrushHex("#F1F5F9") : UiTheme.BrushHex("#FFFFFF", 14)),
                    Padding = new Thickness(7, 2, 7, 2),
                    Margin = new Thickness(10, 0, 0, 0),
                    VerticalAlignment = VerticalAlignment.Center,
                    Child = new TextBlock
                    {
                        Text = isEnabled.Value ? "● 运行中" : "○ 已关闭",
                        FontSize = 10.5,
                        FontWeight = FontWeights.SemiBold,
                        Foreground = isEnabled.Value ? UiTheme.FgSuccess(GlassMode) : UiTheme.FgMuted(GlassMode)
                    }
                };
                nameRow.Children.Add(statusPill);
            }
            titleStack.Children.Add(nameRow);

            if (!string.IsNullOrEmpty(subtitle))
            {
                titleStack.Children.Add(new TextBlock
                {
                    Text = subtitle,
                    FontSize = 11.5,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    TextWrapping = TextWrapping.Wrap,
                    Margin = new Thickness(0, 4, 0, 0)
                });
            }
            leftDock.Children.Add(titleStack);
            topDock.Children.Add(leftDock);

            hero.Child = topDock;
            return hero;
        }

        private Border BuildSettingsSectionCard(string title, string subtitle, out StackPanel bodyStack)
        {
            var card = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = UiTheme.CardBg(GlassMode),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(18, 14, 18, 14),
                Margin = new Thickness(0, 0, 0, 12)
            };
            bodyStack = new StackPanel();
            if (!string.IsNullOrEmpty(title))
            {
                bodyStack.Children.Add(new TextBlock
                {
                    Text = title,
                    FontSize = 13.5,
                    FontWeight = FontWeights.Bold,
                    Foreground = UiTheme.FgPrimary(GlassMode)
                });
            }
            if (!string.IsNullOrEmpty(subtitle))
            {
                bodyStack.Children.Add(new TextBlock
                {
                    Text = subtitle,
                    FontSize = 11.5,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    TextWrapping = TextWrapping.Wrap,
                    Margin = new Thickness(0, 3, 0, 10)
                });
            }
            else if (!string.IsNullOrEmpty(title))
            {
                bodyStack.Children.Add(new Border { Height = 8 });
            }
            card.Child = bodyStack;
            return card;
        }

        private void AddSettingToggleRow(
            StackPanel parent,
            string title,
            string description,
            bool isOn,
            Action<bool> onChanged,
            bool showBottomDivider = true,
            bool dimmed = false,
            string tooltip = null)
        {
            var row = new DockPanel
            {
                Margin = new Thickness(0, 7, 0, 7),
                Opacity = dimmed ? 0.52 : 1.0,
                ToolTip = tooltip
            };

            var sw = MakeLumeSwitch(isOn, onChanged);
            sw.Margin = new Thickness(14, 0, 0, 0);
            DockPanel.SetDock(sw, Dock.Right);
            row.Children.Add(sw);

            var textSp = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
            textSp.Children.Add(new TextBlock
            {
                Text = title,
                FontSize = 12.8,
                FontWeight = FontWeights.Medium,
                Foreground = UiTheme.FgPrimary(GlassMode)
            });
            if (!string.IsNullOrEmpty(description))
            {
                textSp.Children.Add(new TextBlock
                {
                    Text = description,
                    FontSize = 11.2,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    TextWrapping = TextWrapping.Wrap,
                    Margin = new Thickness(0, 2, 0, 0)
                });
            }
            row.Children.Add(textSp);
            parent.Children.Add(row);

            if (showBottomDivider)
            {
                parent.Children.Add(new Border
                {
                    Height = 1,
                    Background = UiTheme.DividerBrush(GlassMode),
                    Margin = new Thickness(0, 2, 0, 2)
                });
            }
        }

        private UIElement BuildSegmentedRow(
            string label,
            Tuple<string, string>[] options,
            string activeKey,
            Action<string> onSelect)
        {
            var row = new DockPanel { Margin = new Thickness(0, 4, 0, 10) };
            if (!string.IsNullOrEmpty(label))
            {
                var lbl = new TextBlock
                {
                    Text = label,
                    FontSize = 12.5,
                    FontWeight = FontWeights.Medium,
                    Foreground = UiTheme.FgSecondary(GlassMode),
                    Width = 94,
                    VerticalAlignment = VerticalAlignment.Center
                };
                DockPanel.SetDock(lbl, Dock.Left);
                row.Children.Add(lbl);
            }
            row.Children.Add(BuildSegmentedControl(options, activeKey, onSelect));
            return row;
        }

        private Border BuildSegmentedControl(
            Tuple<string, string>[] options,
            string activeKey,
            Action<string> onSelect)
        {
            bool day = UiTheme.IsDay(GlassMode);
            var tray = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = day ? UiTheme.BrushHex("#EFEFF4") : UiTheme.BrushHex("#12141A"),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(3),
                HorizontalAlignment = HorizontalAlignment.Left
            };
            var wp = new WrapPanel { Orientation = Orientation.Horizontal };
            foreach (Tuple<string, string> opt in options)
            {
                string key = opt.Item1;
                string text = opt.Item2;
                bool active = string.Equals(activeKey ?? "", key, StringComparison.OrdinalIgnoreCase);

                var item = new Border
                {
                    CornerRadius = new CornerRadius(7.5),
                    Padding = new Thickness(12, 5.5, 12, 5.5),
                    Margin = new Thickness(1.5),
                    Background = active ? UiTheme.AccentSolid(GlassMode) : Brushes.Transparent,
                    Cursor = Cursors.Hand,
                    Tag = active ? "ColoredButton" : null
                };
                var tb = new TextBlock
                {
                    Text = text,
                    FontSize = 11.8,
                    FontWeight = active ? FontWeights.SemiBold : FontWeights.Normal,
                    Foreground = active ? Brushes.White : UiTheme.FgSecondary(GlassMode)
                };
                item.Child = tb;
                if (!active)
                {
                    item.MouseEnter += delegate
                    {
                        item.Background = day ? UiTheme.BrushHex("#E2E4EC") : UiTheme.BrushHex("#FFFFFF", 16);
                        tb.Foreground = UiTheme.FgPrimary(GlassMode);
                    };
                    item.MouseLeave += delegate
                    {
                        item.Background = Brushes.Transparent;
                        tb.Foreground = UiTheme.FgSecondary(GlassMode);
                    };
                }
                item.MouseLeftButtonUp += delegate { if (onSelect != null) onSelect(key); };
                wp.Children.Add(item);
            }
            tray.Child = wp;
            return tray;
        }

        private Border BuildInnerSubTabBar(
            Tuple<string, string>[] tabs,
            string activeKey,
            Action<string> onSelect)
        {
            bool day = UiTheme.IsDay(GlassMode);
            var bar = new Border
            {
                CornerRadius = new CornerRadius(12),
                Background = day ? UiTheme.BrushHex("#EAECEF") : UiTheme.BrushHex("#161820"),
                BorderBrush = UiTheme.DividerBrush(GlassMode),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(4),
                HorizontalAlignment = HorizontalAlignment.Left,
                Margin = new Thickness(0, 0, 0, 12)
            };
            var sp = new StackPanel { Orientation = Orientation.Horizontal };
            foreach (Tuple<string, string> t in tabs)
            {
                string k = t.Item1;
                string lbl = t.Item2;
                bool active = string.Equals(activeKey, k, StringComparison.OrdinalIgnoreCase);
                var pill = new Border
                {
                    CornerRadius = new CornerRadius(9),
                    Padding = new Thickness(16, 6.5, 16, 6.5),
                    Margin = new Thickness(2, 0, 2, 0),
                    Background = active
                        ? (day ? Brushes.White : UiTheme.BrushHex("#2A2F3D"))
                        : Brushes.Transparent,
                    BorderBrush = active ? UiTheme.DividerBrush(GlassMode) : Brushes.Transparent,
                    BorderThickness = new Thickness(active ? 1 : 0),
                    Cursor = Cursors.Hand
                };
                var txt = new TextBlock
                {
                    Text = lbl,
                    FontSize = 12.2,
                    FontWeight = active ? FontWeights.SemiBold : FontWeights.Normal,
                    Foreground = active ? UiTheme.FgPrimary(GlassMode) : UiTheme.FgSecondary(GlassMode)
                };
                pill.Child = txt;
                if (!active)
                {
                    pill.MouseEnter += delegate { txt.Foreground = UiTheme.FgPrimary(GlassMode); };
                    pill.MouseLeave += delegate { txt.Foreground = UiTheme.FgSecondary(GlassMode); };
                }
                pill.MouseLeftButtonUp += delegate { if (onSelect != null) onSelect(k); };
                sp.Children.Add(pill);
            }
            bar.Child = sp;
            return bar;
        }

        /// <summary>
        /// Compact HCI Slider Block: Label (top-left) + Value Pill (top-right) + Slider immediately below.
        /// Eliminates wide horizontal eye-jumps on 1080p/2K/4K screens.
        /// </summary>
        private void AddCompactSlider(
            StackPanel parent,
            string label,
            double min,
            double max,
            double step,
            double currentValue,
            Func<double, string> formatter,
            Action<double> onLiveChange,
            Action onCommit,
            bool dimmed = false)
        {
            bool day = UiTheme.IsDay(GlassMode);
            double clamped = Math.Max(min, Math.Min(max, currentValue));

            var wrap = new StackPanel
            {
                Margin = new Thickness(0, 4, 0, 10),
                Opacity = dimmed ? 0.5 : 1.0
            };

            var head = new DockPanel { Margin = new Thickness(0, 0, 0, 3) };
            var valTxt = new TextBlock
            {
                Text = formatter(clamped),
                Foreground = UiTheme.FgAccent(GlassMode),
                FontSize = 11.2,
                FontWeight = FontWeights.SemiBold
            };
            var valPill = new Border
            {
                CornerRadius = new CornerRadius(6),
                Background = day ? UiTheme.BrushHex("#EBF4FF") : UiTheme.BrushHex("#5B7BEA", 30),
                Padding = new Thickness(7, 1.5, 7, 1.5),
                Child = valTxt
            };
            DockPanel.SetDock(valPill, Dock.Right);
            head.Children.Add(valPill);
            head.Children.Add(new TextBlock
            {
                Text = label,
                Foreground = UiTheme.FgPrimary(GlassMode),
                FontSize = 12,
                VerticalAlignment = VerticalAlignment.Center
            });
            wrap.Children.Add(head);

            var slider = new Slider
            {
                Minimum = min,
                Maximum = max,
                Value = clamped,
                TickFrequency = step,
                IsSnapToTickEnabled = true,
                SmallChange = step,
                LargeChange = step * 5,
                Cursor = Cursors.Hand
            };
            slider.ValueChanged += delegate(object s, RoutedPropertyChangedEventArgs<double> ev)
            {
                valTxt.Text = formatter(ev.NewValue);
                if (onLiveChange != null) onLiveChange(ev.NewValue);
            };
            slider.PreviewMouseUp += delegate { if (onCommit != null) onCommit(); };
            slider.KeyUp += delegate { if (onCommit != null) onCommit(); };
            wrap.Children.Add(slider);

            parent.Children.Add(wrap);
        }

        private Grid BuildTwoColGrid(out StackPanel leftCol, out StackPanel rightCol, double gap = 28)
        {
            var g = new Grid();
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(gap) });
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            leftCol = new StackPanel();
            rightCol = new StackPanel();
            Grid.SetColumn(leftCol, 0);
            Grid.SetColumn(rightCol, 2);
            g.Children.Add(leftCol);
            g.Children.Add(rightCol);
            return g;
        }

        private UIElement BuildSkinChoiceCards(Tuple<string, string, string, string>[] skins, string activeKey, Action<string> onSelect)
        {
            bool day = UiTheme.IsDay(GlassMode);
            var grid = new System.Windows.Controls.Primitives.UniformGrid
            {
                Columns = skins.Length,
                Margin = new Thickness(-4, 2, -4, 6)
            };
            foreach (var sk in skins)
            {
                string key = sk.Item1;
                string name = sk.Item2;
                string swatchHex1 = sk.Item3;
                string swatchHex2 = sk.Item4;
                bool active = string.Equals(activeKey, key, StringComparison.OrdinalIgnoreCase);

                var card = new Border
                {
                    CornerRadius = new CornerRadius(11),
                    Background = active
                        ? (day ? UiTheme.BrushHex("#EBF4FF") : UiTheme.BrushHex("#5B7BEA", 36))
                        : (day ? UiTheme.BrushHex("#F7F8FA") : UiTheme.BrushHex("#1D2028")),
                    BorderBrush = active ? UiTheme.AccentSolid(GlassMode) : UiTheme.DividerBrush(GlassMode),
                    BorderThickness = new Thickness(active ? 1.5 : 1),
                    Padding = new Thickness(10, 9, 10, 9),
                    Margin = new Thickness(4),
                    Cursor = Cursors.Hand
                };
                var sp = new StackPanel();
                var grad = new LinearGradientBrush { StartPoint = new Point(0, 0), EndPoint = new Point(1, 1) };
                grad.GradientStops.Add(new GradientStop(UiTheme.ParseHex(swatchHex1), 0));
                grad.GradientStops.Add(new GradientStop(UiTheme.ParseHex(swatchHex2), 1));
                grad.Freeze();
                var preview = new Border
                {
                    Height = 22,
                    CornerRadius = new CornerRadius(6),
                    Background = grad,
                    BorderBrush = UiTheme.BrushHex("#FFFFFF", 65),
                    BorderThickness = new Thickness(1),
                    Margin = new Thickness(0, 0, 0, 7)
                };
                sp.Children.Add(preview);
                sp.Children.Add(new TextBlock
                {
                    Text = name,
                    FontSize = 11.8,
                    FontWeight = active ? FontWeights.SemiBold : FontWeights.Normal,
                    Foreground = active ? UiTheme.FgPrimary(GlassMode) : UiTheme.FgSecondary(GlassMode),
                    HorizontalAlignment = HorizontalAlignment.Center
                });
                card.Child = sp;
                card.MouseLeftButtonUp += delegate { if (onSelect != null) onSelect(key); };
                grid.Children.Add(card);
            }
            return grid;
        }
    }
}