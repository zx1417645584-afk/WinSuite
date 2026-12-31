using System;
using System.Collections.Concurrent;
using System.IO;
using System.Text;
using System.Windows;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Effects;

namespace DeskPilot
{
    /// <summary>
    /// Modern Minimalist Matte-Dark & Light-Blue Design System inspired by Lume Desktop:
    /// - Dark Matte ("lume_dark", default; also accepts legacy "frost" | "deep" | "crystal"):
    ///   Obsidian canvas (#121212), matte cards (#191B20), elevated controls (#25282E), cobalt-indigo accent (#5B7BEA)
    /// - Light Blue ("lume_light", also accepts legacy "day"):
    ///   Apple-gray canvas (#F5F5F7), soft ice-blue rail (#EDF3FA), crisp white cards (#FFFFFF), electric blue accent (#0A84FF)
    /// </summary>
    public static class UiTheme
    {
        public static readonly DropShadowEffect TextShadowDark;
        public static readonly DropShadowEffect WindowShadowDark;
        public static readonly DropShadowEffect WindowShadowLight;
        public static readonly DropShadowEffect CardShadowDark;
        public static readonly DropShadowEffect CardShadowLight;

        static UiTheme()
        {
            TextShadowDark = new DropShadowEffect { Color = Colors.Black, BlurRadius = 5, ShadowDepth = 1, Opacity = 0.45 };
            TextShadowDark.Freeze();

            WindowShadowDark = new DropShadowEffect { Color = Color.FromRgb(0, 0, 0), BlurRadius = 12, ShadowDepth = 2, Direction = 270, Opacity = 0.24 };
            WindowShadowDark.Freeze();

            WindowShadowLight = new DropShadowEffect { Color = Color.FromRgb(15, 23, 42), BlurRadius = 12, ShadowDepth = 2, Direction = 270, Opacity = 0.11 };
            WindowShadowLight.Freeze();

            CardShadowDark = new DropShadowEffect { Color = Color.FromRgb(0, 0, 0), BlurRadius = 12, ShadowDepth = 2, Direction = 270, Opacity = 0.22 };
            CardShadowDark.Freeze();

            CardShadowLight = new DropShadowEffect { Color = Color.FromRgb(15, 23, 42), BlurRadius = 12, ShadowDepth = 2, Direction = 270, Opacity = 0.06 };
            CardShadowLight.Freeze();
        }

        public static string NormalizeMode(string mode)
        {
            if (string.IsNullOrEmpty(mode)) return "lume_dark";
            if (mode == "day" || mode == "lume_light") return "lume_light";
            if (mode == "crystal" || mode == "lume_glass") return "lume_glass";
            return "lume_dark";
        }

        public static bool IsDay(string mode)
        {
            return mode == "day" || mode == "lume_light";
        }

        public static bool IsTranslucentDark(string mode)
        {
            return mode == "crystal" || mode == "lume_glass";
        }

        public static string ModeDisplayLabel(string mode)
        {
            if (IsDay(mode)) return "☀ 浅蓝极简";
            if (IsTranslucentDark(mode)) return "✦ 液态深玻";
            return "🌙 深空哑光";
        }

        public static string NextMode(string mode)
        {
            if (IsDay(mode)) return "lume_dark";
            if (IsTranslucentDark(mode)) return "lume_light";
            return "lume_glass";
        }

        // NEVER attach DropShadowEffect to text inside MainWindow UI (keeps ClearType razor-sharp)
        public static DropShadowEffect TextShadowFor(string mode) { return null; }
        public static DropShadowEffect WindowShadowFor(string mode) { return IsDay(mode) ? WindowShadowLight : WindowShadowDark; }
        public static DropShadowEffect CardShadowFor(string mode) { return null; }

        // Legacy static accessors kept for compatibility
        public static DropShadowEffect TextShadow { get { return TextShadowDark; } }
        public static DropShadowEffect WindowShadow { get { return WindowShadowDark; } }
        public static DropShadowEffect CardShadow { get { return CardShadowDark; } }

        public static Color ParseHex(string hex, byte alpha = 255)
        {
            try
            {
                Color c = (Color)ColorConverter.ConvertFromString(hex);
                return Color.FromArgb(alpha, c.R, c.G, c.B);
            }
            catch
            {
                return Color.FromArgb(alpha, 91, 123, 234);
            }
        }

        private static readonly ConcurrentDictionary<string, SolidColorBrush> _brushCache =
            new ConcurrentDictionary<string, SolidColorBrush>(StringComparer.OrdinalIgnoreCase);

        public static SolidColorBrush BrushHex(string hex, byte alpha = 255)
        {
            string key = (hex ?? "") + "|" + alpha;
            SolidColorBrush cached;
            if (_brushCache.TryGetValue(key, out cached)) return cached;
            var b = new SolidColorBrush(ParseHex(hex, alpha));
            b.Freeze();
            if (_brushCache.Count < 512) _brushCache.TryAdd(key, b);
            return b;
        }

        // Theme-aware typography brushes (Lume neutral hierarchy, tuned for WCAG AA contrast in Day & Liquid Glass)
        public static SolidColorBrush FgPrimary(string mode) { return IsDay(mode) ? BrushHex("#18181B") : BrushHex("#F8FAFC"); }
        public static SolidColorBrush FgSecondary(string mode) { return IsDay(mode) ? BrushHex("#52525B") : BrushHex("#B2BAC8"); }
        public static SolidColorBrush FgMuted(string mode) { return IsDay(mode) ? BrushHex("#6B7280") : BrushHex("#818998"); }
        public static SolidColorBrush FgAccent(string mode) { return IsDay(mode) ? BrushHex("#0A84FF") : BrushHex("#7C9BFF"); }
        public static SolidColorBrush FgAccentSoft(string mode) { return IsDay(mode) ? BrushHex("#0071E3") : BrushHex("#A5B8FF"); }
        public static SolidColorBrush FgSuccess(string mode) { return IsDay(mode) ? BrushHex("#15803D") : BrushHex("#4ADE80"); }
        public static SolidColorBrush DividerBrush(string mode) { return IsDay(mode) ? BrushHex("#DCDCE4") : BrushHex("#FFFFFF", 24); }
        public static SolidColorBrush AccentSolid(string mode) { return IsDay(mode) ? BrushHex("#0A84FF") : BrushHex("#5B7BEA"); }
        public static SolidColorBrush ControlBg(string mode) { return IsDay(mode) ? BrushHex("#E8E8ED") : BrushHex("#25282E"); }
        public static SolidColorBrush ControlHoverBg(string mode) { return IsDay(mode) ? BrushHex("#DCDCE3") : BrushHex("#2F333C"); }

        // Main outer shell surface
        public static Brush ShellWash(string mode)
        {
            if (IsDay(mode)) return BrushHex("#F5F5F7", 252);
            if (IsTranslucentDark(mode))
            {
                var g = new LinearGradientBrush { StartPoint = new Point(0.05, 0), EndPoint = new Point(0.95, 1) };
                g.GradientStops.Add(new GradientStop(Color.FromArgb(218, 22, 24, 30), 0.0));
                g.GradientStops.Add(new GradientStop(Color.FromArgb(228, 16, 17, 22), 0.55));
                g.GradientStops.Add(new GradientStop(Color.FromArgb(236, 12, 13, 17), 1.0));
                g.Freeze();
                return g;
            }
            return BrushHex("#121212", 254);
        }

        // Subtle top optical sheen (only visible in translucent liquid-glass mode; ultra-clean matte in dark/light)
        public static Brush JadeTopDomeSheen(string mode)
        {
            if (!IsTranslucentDark(mode)) return Brushes.Transparent;
            var g = new LinearGradientBrush { StartPoint = new Point(0.5, 0), EndPoint = new Point(0.5, 1) };
            g.GradientStops.Add(new GradientStop(Color.FromArgb(34, 255, 255, 255), 0.0));
            g.GradientStops.Add(new GradientStop(Color.FromArgb(10, 148, 178, 255), 0.14));
            g.GradientStops.Add(new GradientStop(Color.FromArgb(0, 255, 255, 255), 0.32));
            g.Freeze();
            return g;
        }

        // Crisp minimalist outer rim
        public static Brush GlassRimHighlight(string mode)
        {
            if (IsDay(mode)) return BrushHex("#D8D8DF");
            if (IsTranslucentDark(mode))
            {
                var g = new LinearGradientBrush { StartPoint = new Point(0, 0), EndPoint = new Point(1, 1) };
                g.GradientStops.Add(new GradientStop(Color.FromArgb(145, 255, 255, 255), 0.0));
                g.GradientStops.Add(new GradientStop(Color.FromArgb(72, 138, 166, 255), 0.35));
                g.GradientStops.Add(new GradientStop(Color.FromArgb(28, 255, 255, 255), 0.72));
                g.GradientStops.Add(new GradientStop(Color.FromArgb(95, 180, 198, 255), 1.0));
                g.Freeze();
                return g;
            }
            return BrushHex("#FFFFFF", 22);
        }

        // Matte hairline card border
        public static Brush JadeCardRim(string mode)
        {
            if (IsDay(mode)) return BrushHex("#E1E1E6");
            if (IsTranslucentDark(mode))
            {
                var g = new LinearGradientBrush { StartPoint = new Point(0, 0), EndPoint = new Point(1, 1) };
                g.GradientStops.Add(new GradientStop(Color.FromArgb(88, 255, 255, 255), 0.0));
                g.GradientStops.Add(new GradientStop(Color.FromArgb(28, 138, 166, 255), 0.5));
                g.GradientStops.Add(new GradientStop(Color.FromArgb(42, 255, 255, 255), 1.0));
                g.Freeze();
                return g;
            }
            return BrushHex("#FFFFFF", 18);
        }

        public static Brush TopBarBg(string mode)
        {
            if (IsDay(mode)) return BrushHex("#F5F5F7", 252);
            if (IsTranslucentDark(mode)) return BrushHex("#15171D", 175);
            return BrushHex("#121212", 254);
        }

        public static SolidColorBrush SidebarBg(string mode)
        {
            if (IsDay(mode)) return BrushHex("#EDF3FA", 252);
            if (IsTranslucentDark(mode)) return BrushHex("#14161C", 165);
            return BrushHex("#121212", 254);
        }

        public static Brush CardBg(string mode)
        {
            if (IsDay(mode)) return BrushHex("#FFFFFF", 255);
            if (IsTranslucentDark(mode)) return BrushHex("#1D2028", 194);
            return BrushHex("#191B20", 255);
        }

        public static SolidColorBrush InnerCardBg(string mode)
        {
            if (IsDay(mode)) return BrushHex("#F5F6F9", 255);
            if (IsTranslucentDark(mode)) return BrushHex("#161820", 178);
            return BrushHex("#20232A", 255);
        }

        public static SolidColorBrush InputBg(string mode)
        {
            if (IsDay(mode)) return BrushHex("#F7F7F9", 255);
            if (IsTranslucentDark(mode)) return BrushHex("#252832", 185);
            return BrushHex("#25282E", 255);
        }

        public static SolidColorBrush CanvasGlassBg(string mode)
        {
            if (IsDay(mode)) return BrushHex("#FFFFFF", 255);
            if (IsTranslucentDark(mode)) return BrushHex("#141720", 160);
            return BrushHex("#16181D", 255);
        }

        public static SolidColorBrush StatusBarBg(string mode)
        {
            if (IsDay(mode)) return BrushHex("#EFEFF4", 252);
            if (IsTranslucentDark(mode)) return BrushHex("#12141A", 180);
            return BrushHex("#15161A", 254);
        }

        public static void ApplyGlassControlStyles(Window win, string mode)
        {
            bool day = IsDay(mode);
            string accent = day ? "#0A84FF" : "#5B7BEA";
            string accentSoft = day ? "#3B9EFF" : "#7492F6";
            string scrollThumb = day ? "#441D1D1F" : "#44FFFFFF";
            string scrollHover = day ? "#990A84FF" : "#AA5B7BEA";
            string cbFg = day ? "#1D1D1F" : "#F5F6FA";
            string cbBg = day ? "#FFF7F7F9" : "#FF25282E";
            string cbBd = day ? "#FFD1D1D8" : "#38FFFFFF";
            string slTrack = day ? "#FFD2D2D8" : "#FF3E414B";
            string thumbBorder = day ? "#FF0A84FF" : "#FF5B7BEA";
            string comboFg = day ? "#1D1D1F" : "#F5F6FA";
            string comboBg = day ? "#FFF7F7F9" : "#FF25282E";
            string comboBd = day ? "#FFE1E1E6" : "#26FFFFFF";
            string comboArrow = day ? "#6E6E73" : "#A1A7B5";
            string popupBg = day ? "#FFFFFFFF" : "#FF1C1E24";
            string popupBd = day ? "#FFE1E1E6" : "#2EFFFFFF";
            string itemFg = day ? "#1D1D1F" : "#F5F6FA";
            string itemHover = day ? "#FFEDEDF1" : "#FF2B2E36";
            string itemSel = day ? "#FF0A84FF" : "#FF5B7BEA";
            string tbBg = day ? "#FFFFFFFF" : "#FF1E2128";
            string tbFg = day ? "#FF1D1D1F" : "#FFF5F6FA";
            string tbBd = day ? "#FFD8D8DF" : "#26FFFFFF";

            string xaml = string.Format(@"
<ResourceDictionary xmlns=""http://schemas.microsoft.com/winfx/2006/xaml/presentation""
                    xmlns:x=""http://schemas.microsoft.com/winfx/2006/xaml"">

  <Style TargetType=""TextBox"">
    <Setter Property=""Background"" Value=""{19}""/>
    <Setter Property=""Foreground"" Value=""{20}""/>
    <Setter Property=""CaretBrush"" Value=""{16}""/>
    <Setter Property=""BorderBrush"" Value=""{21}""/>
    <Setter Property=""BorderThickness"" Value=""1""/>
    <Setter Property=""Padding"" Value=""8,4,8,4""/>
    <Setter Property=""VerticalContentAlignment"" Value=""Center""/>
    <Setter Property=""Template"">
      <Setter.Value>
        <ControlTemplate TargetType=""TextBox"">
          <Border x:Name=""bd"" CornerRadius=""8"" Background=""{{TemplateBinding Background}}""
                  BorderBrush=""{{TemplateBinding BorderBrush}}"" BorderThickness=""{{TemplateBinding BorderThickness}}"">
            <ScrollViewer x:Name=""PART_ContentHost"" Margin=""0"" VerticalAlignment=""{{TemplateBinding VerticalContentAlignment}}""/>
          </Border>
          <ControlTemplate.Triggers>
            <Trigger Property=""IsKeyboardFocused"" Value=""True"">
              <Setter TargetName=""bd"" Property=""BorderBrush"" Value=""{16}""/>
            </Trigger>
          </ControlTemplate.Triggers>
        </ControlTemplate>
      </Setter.Value>
    </Setter>
  </Style>

  <Style TargetType=""ScrollBar"">
    <Setter Property=""Width"" Value=""6""/>
    <Setter Property=""MinWidth"" Value=""6""/>
    <Setter Property=""Background"" Value=""Transparent""/>
    <Setter Property=""Template"">
      <Setter.Value>
        <ControlTemplate TargetType=""ScrollBar"">
          <Grid Background=""Transparent"" Margin=""1,2,1,2"">
            <Track x:Name=""PART_Track"" IsDirectionReversed=""True"">
              <Track.Thumb>
                <Thumb>
                  <Thumb.Template>
                    <ControlTemplate TargetType=""Thumb"">
                      <Border x:Name=""tb"" CornerRadius=""3"" Background=""{0}""/>
                      <ControlTemplate.Triggers>
                        <Trigger Property=""IsMouseOver"" Value=""True"">
                          <Setter TargetName=""tb"" Property=""Background"" Value=""{1}""/>
                        </Trigger>
                      </ControlTemplate.Triggers>
                    </ControlTemplate>
                  </Thumb.Template>
                </Thumb>
              </Track.Thumb>
            </Track>
          </Grid>
        </ControlTemplate>
      </Setter.Value>
    </Setter>
  </Style>

  <Style TargetType=""CheckBox"">
    <Setter Property=""Foreground"" Value=""{2}""/>
    <Setter Property=""Cursor"" Value=""Hand""/>
    <Setter Property=""Template"">
      <Setter.Value>
        <ControlTemplate TargetType=""CheckBox"">
          <StackPanel Orientation=""Horizontal"" VerticalAlignment=""Center"">
            <Border x:Name=""box"" Width=""17"" Height=""17"" CornerRadius=""5""
                    Background=""{3}"" BorderBrush=""{4}"" BorderThickness=""1""
                    VerticalAlignment=""Center"" Margin=""0,0,8,0"">
              <Path x:Name=""check"" Visibility=""Collapsed"" Data=""M 3.8,8.3 L 6.8,11.3 L 13,4.8""
                    Stroke=""#FFFFFF"" StrokeThickness=""2"" StrokeStartLineCap=""Round"" StrokeEndLineCap=""Round"" StrokeLineJoin=""Round""/>
            </Border>
            <ContentPresenter VerticalAlignment=""Center""/>
          </StackPanel>
          <ControlTemplate.Triggers>
            <Trigger Property=""IsChecked"" Value=""True"">
              <Setter TargetName=""box"" Property=""Background"" Value=""{16}""/>
              <Setter TargetName=""box"" Property=""BorderBrush"" Value=""{16}""/>
              <Setter TargetName=""check"" Property=""Visibility"" Value=""Visible""/>
            </Trigger>
            <Trigger Property=""IsMouseOver"" Value=""True"">
              <Setter TargetName=""box"" Property=""BorderBrush"" Value=""{17}""/>
            </Trigger>
          </ControlTemplate.Triggers>
        </ControlTemplate>
      </Setter.Value>
    </Setter>
  </Style>

  <Style TargetType=""Slider"">
    <Setter Property=""Foreground"" Value=""{16}""/>
    <Setter Property=""Template"">
      <Setter.Value>
        <ControlTemplate TargetType=""Slider"">
          <Grid VerticalAlignment=""Center"" Height=""22"">
            <Border Height=""4"" CornerRadius=""2"" Background=""{5}"" VerticalAlignment=""Center""/>
            <Track x:Name=""PART_Track"">
              <Track.DecreaseRepeatButton>
                <RepeatButton Command=""Slider.DecreaseLarge"">
                  <RepeatButton.Template>
                    <ControlTemplate TargetType=""RepeatButton"">
                      <Border Height=""4"" CornerRadius=""2"" VerticalAlignment=""Center"" Background=""{16}""/>
                    </ControlTemplate>
                  </RepeatButton.Template>
                </RepeatButton>
              </Track.DecreaseRepeatButton>
              <Track.IncreaseRepeatButton>
                <RepeatButton Command=""Slider.IncreaseLarge"">
                  <RepeatButton.Template>
                    <ControlTemplate TargetType=""RepeatButton"">
                      <Border Height=""4"" Background=""Transparent""/>
                    </ControlTemplate>
                  </RepeatButton.Template>
                </RepeatButton>
              </Track.IncreaseRepeatButton>
              <Track.Thumb>
                <Thumb Width=""14"" Height=""14"">
                  <Thumb.Template>
                    <ControlTemplate TargetType=""Thumb"">
                      <Ellipse x:Name=""dot"" Width=""14"" Height=""14"" Fill=""#FFFFFFFF"" Stroke=""{18}"" StrokeThickness=""2""/>
                    </ControlTemplate>
                  </Thumb.Template>
                </Thumb>
              </Track.Thumb>
            </Track>
          </Grid>
        </ControlTemplate>
      </Setter.Value>
    </Setter>
  </Style>

  <Style TargetType=""ComboBoxItem"">
    <Setter Property=""Foreground"" Value=""{12}""/>
    <Setter Property=""Background"" Value=""Transparent""/>
    <Setter Property=""Padding"" Value=""10,6,10,6""/>
    <Setter Property=""Cursor"" Value=""Hand""/>
    <Setter Property=""Template"">
      <Setter.Value>
        <ControlTemplate TargetType=""ComboBoxItem"">
          <Border x:Name=""bd"" Background=""{{TemplateBinding Background}}"" CornerRadius=""6"" Padding=""{{TemplateBinding Padding}}"" Margin=""3,1,3,1"">
            <ContentPresenter/>
          </Border>
          <ControlTemplate.Triggers>
            <Trigger Property=""IsHighlighted"" Value=""True"">
              <Setter TargetName=""bd"" Property=""Background"" Value=""{13}""/>
            </Trigger>
            <Trigger Property=""IsSelected"" Value=""True"">
              <Setter TargetName=""bd"" Property=""Background"" Value=""{14}""/>
              <Setter Property=""Foreground"" Value=""#FFFFFFFF""/>
            </Trigger>
          </ControlTemplate.Triggers>
        </ControlTemplate>
      </Setter.Value>
    </Setter>
  </Style>

  <Style TargetType=""ComboBox"">
    <Setter Property=""Foreground"" Value=""{6}""/>
    <Setter Property=""Padding"" Value=""10,4,24,4""/>
    <Setter Property=""Cursor"" Value=""Hand""/>
    <Setter Property=""Template"">
      <Setter.Value>
        <ControlTemplate TargetType=""ComboBox"">
          <Grid>
            <ToggleButton x:Name=""ToggleButton"" Focusable=""False"" ClickMode=""Press""
                          IsChecked=""{{Binding Path=IsDropDownOpen, Mode=TwoWay, RelativeSource={{RelativeSource TemplatedParent}}}}"">
              <ToggleButton.Template>
                <ControlTemplate TargetType=""ToggleButton"">
                  <Border x:Name=""bg"" CornerRadius=""8"" Background=""{7}"" BorderBrush=""{8}"" BorderThickness=""1"">
                    <Grid>
                      <Grid.ColumnDefinitions>
                        <ColumnDefinition/>
                        <ColumnDefinition Width=""22""/>
                      </Grid.ColumnDefinitions>
                      <Path Grid.Column=""1"" Data=""M 0 0 L 4 4 L 8 0"" Stroke=""{9}"" StrokeThickness=""1.5""
                            HorizontalAlignment=""Center"" VerticalAlignment=""Center"" StrokeStartLineCap=""Round"" StrokeEndLineCap=""Round""/>
                    </Grid>
                  </Border>
                  <ControlTemplate.Triggers>
                    <Trigger Property=""IsMouseOver"" Value=""True"">
                      <Setter TargetName=""bg"" Property=""BorderBrush"" Value=""{16}""/>
                    </Trigger>
                  </ControlTemplate.Triggers>
                </ControlTemplate>
              </ToggleButton.Template>
            </ToggleButton>
            <ContentPresenter x:Name=""ContentSite"" IsHitTestVisible=""False""
                              Content=""{{TemplateBinding SelectionBoxItem}}""
                              ContentTemplate=""{{TemplateBinding SelectionBoxItemTemplate}}""
                              Margin=""10,3,24,3"" VerticalAlignment=""Center"" HorizontalAlignment=""Left""/>
            <Popup x:Name=""Popup"" Placement=""Bottom"" IsOpen=""{{TemplateBinding IsDropDownOpen}}"" AllowsTransparency=""True"" Focusable=""False"" PopupAnimation=""Fade"">
              <Border Margin=""0,4,0,0"" CornerRadius=""10"" Background=""{10}"" BorderBrush=""{11}"" BorderThickness=""1"" MinWidth=""{{TemplateBinding ActualWidth}}"" MaxHeight=""260"">
                <ScrollViewer VerticalScrollBarVisibility=""Auto"">
                  <StackPanel IsItemsHost=""True"" Margin=""0,4,0,4""/>
                </ScrollViewer>
              </Border>
            </Popup>
          </Grid>
        </ControlTemplate>
      </Setter.Value>
    </Setter>
  </Style>
</ResourceDictionary>",
                scrollThumb, scrollHover, cbFg, cbBg, cbBd, slTrack,
                comboFg, comboBg, comboBd, comboArrow,
                popupBg, popupBd, itemFg, itemHover, itemSel,
                "", accent, accentSoft, thumbBorder, tbBg, tbFg, tbBd);

            try
            {
                win.Resources.MergedDictionaries.Clear();
                using (var ms = new MemoryStream(Encoding.UTF8.GetBytes(xaml)))
                {
                    var rd = (ResourceDictionary)XamlReader.Load(ms);
                    win.Resources.MergedDictionaries.Add(rd);
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("UiTheme.ApplyGlassControlStyles", diagEx); }
        }
    }
}
