using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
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
using System.Windows.Media.Animation;
using System.Windows.Media.Effects;
using System.Windows.Media.Imaging;
using Microsoft.Win32;
using WpfBrush = System.Windows.Media.Brush;
using WpfBrushes = System.Windows.Media.Brushes;
using WpfColor = System.Windows.Media.Color;
using WpfPoint = System.Windows.Point;
using WpfRect = System.Windows.Rect;

namespace DeskPilot
{
    public enum LiquidGlassTier
    {
        Full = 0,
        Reduced = 1,
        TransparentFallback = 2
    }

    /// <summary>
    /// Win10 / Win11 Universal Authentic Optical Liquid Glass Engine (ZERO WGC, ZERO yellow border, 0% idle CPU/GPU):
    /// - Desktop-layer surfaces (Widgets, Organizer, Dock, TopSystemBar, ZoneFrames) extract clean live wallpaper pixels
    ///   directly from WorkerW live renderer (Wallpaper Engine / DeskPilot OpenGL via PrintWindow) or Windows static
    ///   wallpaper -> NEVER captures MainWindow or foreground apps, ZERO self-capture!
    /// - Topmost popups (Control Center, Launchpad, Radial Menu) capture padded live screen pixels BEFORE Show()
    /// - Runs 1:1 native-resolution Convex Squircle SDF + exact Snell's Law refraction (nR=1.43, nG=1.52, nB=1.65)
    /// - Crisp unblurred edge refraction + ultra-light 3-pass Gaussian core (radius 2 widgets/Dock, 6 popups)
    /// - Integrated 26px floating ambient drop shadow + single razor-sharp anisotropic liquid-mercury specular rim
    /// - Strict PixelFormats.Pbgra32 premultiplied output -> ZERO dark halo artifacts, 0% idle CPU & GPU!
    /// </summary>
    public static partial class LiquidGlassChrome
    {
        public const double ShadowPadLeft = 18.0;
        public const double ShadowPadTop = 10.0;
        public const double ShadowPadRight = 18.0;
        public const double ShadowPadBottom = 26.0;

        private const int WCA_ACCENT_POLICY = 19;
        private const int ACCENT_DISABLED = 0;
        private const int ACCENT_ENABLE_BLURBEHIND = 3;
        private const int ACCENT_ENABLE_ACRYLICBLURBEHIND = 4;
        private const int DWMWA_WINDOW_CORNER_PREFERENCE = 33;
        private const int DWMWCP_ROUND = 2;
        private const uint WDA_NONE = 0x00000000;
        private const uint WDA_EXCLUDEFROMCAPTURE = 0x00000011;

        private static readonly DropShadowEffect _sharedTextShadow;
        private static readonly DropShadowEffect _sharedFallbackShadow;

        static LiquidGlassChrome()
        {
            _sharedTextShadow = new DropShadowEffect
            {
                Color = Colors.Black,
                BlurRadius = 4.0,
                ShadowDepth = 1.2,
                Direction = 270,
                Opacity = 0.64
            };
            _sharedTextShadow.Freeze();

            _sharedFallbackShadow = new DropShadowEffect
            {
                Color = Colors.Black,
                BlurRadius = 22.0,
                ShadowDepth = 6.0,
                Direction = 270,
                Opacity = 0.34
            };
            _sharedFallbackShadow.Freeze();
        }

        public static DropShadowEffect CreateTextShadow()
        {
            return _sharedTextShadow;
        }

        /// <summary>
        /// Pure-GPU 144Hz popup entrance animation (Scale 0.95 -> 1.0 + Opacity 0 -> target, CubicEaseOut).
        /// </summary>
        /// <summary>
        /// Zero-flash pure-GPU 144Hz popup entrance:
        /// Must be called BEFORE window.Show() so the initial WS_EX_LAYERED frame commits at Opacity=0 / Scale=0.96
        /// (eliminating the classic 1-frame full-opacity flash -> blank vanish -> fade-in blink),
        /// then starts a silky CubicEaseOut ramp the instant ContentRendered fires.
        /// </summary>
        public static void PreparePopupEntrance(Window window, FrameworkElement target, WpfPoint origin, double targetOpacity = -1.0, double durationMs = 148.0)
        {
            if (window == null || target == null) return;
            double finalOpacity = targetOpacity > 0.0 ? targetOpacity : (target.Opacity > 0.05 ? target.Opacity : 1.0);
            var scale = new ScaleTransform(0.955, 0.955);
            target.RenderTransformOrigin = origin;
            target.RenderTransform = scale;
            target.Opacity = 0.0;

            bool started = false;
            EventHandler onRendered = null;
            EventHandler onClosed = null;

            onRendered = delegate
            {
                if (started) return;
                started = true;
                window.ContentRendered -= onRendered;
                window.Closed -= onClosed;

                var ease = new CubicEase { EasingMode = EasingMode.EaseOut };
                ease.Freeze();
                var dur = TimeSpan.FromMilliseconds(durationMs);

                var animScaleX = new DoubleAnimation(0.955, 1.0, dur) { EasingFunction = ease };
                var animScaleY = new DoubleAnimation(0.955, 1.0, dur) { EasingFunction = ease };
                var animOp = new DoubleAnimation(0.0, finalOpacity, dur) { EasingFunction = ease };

                animOp.Completed += delegate
                {
                    scale.BeginAnimation(ScaleTransform.ScaleXProperty, null);
                    scale.BeginAnimation(ScaleTransform.ScaleYProperty, null);
                    target.BeginAnimation(UIElement.OpacityProperty, null);
                    scale.ScaleX = 1.0;
                    scale.ScaleY = 1.0;
                    target.Opacity = finalOpacity;
                };

                scale.BeginAnimation(ScaleTransform.ScaleXProperty, animScaleX);
                scale.BeginAnimation(ScaleTransform.ScaleYProperty, animScaleY);
                target.BeginAnimation(UIElement.OpacityProperty, animOp);
            };

            onClosed = delegate
            {
                window.ContentRendered -= onRendered;
                window.Closed -= onClosed;
            };

            window.ContentRendered += onRendered;
            window.Closed += onClosed;
        }

        public static void PlayPopupEntranceAnimation(FrameworkElement target, WpfPoint origin, double targetOpacity = -1.0, double durationMs = 140.0)
        {
            if (target == null) return;
            double finalOpacity = targetOpacity > 0.0 ? targetOpacity : (target.Opacity > 0.05 ? target.Opacity : 1.0);
            var scale = new ScaleTransform(0.95, 0.95);
            target.RenderTransformOrigin = origin;
            target.RenderTransform = scale;
            target.Opacity = 0.0;

            var ease = new CubicEase { EasingMode = EasingMode.EaseOut };
            var dur = TimeSpan.FromMilliseconds(durationMs);

            var animScaleX = new DoubleAnimation(0.95, 1.0, dur) { EasingFunction = ease };
            var animScaleY = new DoubleAnimation(0.95, 1.0, dur) { EasingFunction = ease };
            var animOp = new DoubleAnimation(0.0, finalOpacity, dur) { EasingFunction = ease };

            scale.BeginAnimation(ScaleTransform.ScaleXProperty, animScaleX);
            scale.BeginAnimation(ScaleTransform.ScaleYProperty, animScaleY);
            target.BeginAnimation(UIElement.OpacityProperty, animOp);
        }

        /// <summary>
        /// Unified multi-skin normalization across all glass components:
        /// - "liquid": True Apple/Lume Optical Liquid Glass (default)
        /// - "obsidian": Sleek dark obsidian optical glass (high contrast on bright wallpapers)
        /// - "aurora": Iridescent cyan/violet liquid refraction
        /// - "crystal": Ultra-clear low-frost pure water-droplet glass
        /// Legacy ugly "frost" / "glass_pill" map smoothly to "liquid"; "matte" maps to "obsidian"; "minimal" maps to "crystal".
        /// </summary>
        public static string NormalizeSkin(string style)
        {
            if (string.IsNullOrEmpty(style)) return "liquid";
            string s = style.Trim().ToLowerInvariant();
            if (s == "obsidian" || s == "matte") return "obsidian";
            if (s == "aurora") return "aurora";
            if (s == "crystal" || s == "minimal") return "crystal";
            return "liquid";
        }

        private static readonly object _scrollStyleSync = new object();
        private static Style _cachedGlassScrollStyle;
        private static System.Windows.Threading.Dispatcher _cachedGlassScrollDispatcher;

        /// <summary>
        /// Replaces ugly Win98 white scrollbars with an ultra-slim 4px macOS translucent glass thumb scrollbar.
        /// Caches the sealed XAML Style per Dispatcher to eliminate repeated XamlReader.Parse overhead.
        /// </summary>
        public static void ApplyGlassScrollViewerStyle(ScrollViewer sv)
        {
            if (sv == null) return;
            try
            {
                Style sbStyle = null;
                var disp = sv.Dispatcher;
                lock (_scrollStyleSync)
                {
                    if (_cachedGlassScrollStyle != null && _cachedGlassScrollDispatcher == disp)
                        sbStyle = _cachedGlassScrollStyle;
                }
                if (sbStyle == null)
                {
                    const string xaml =
                        "<Style xmlns='http://schemas.microsoft.com/winfx/2006/xaml/presentation' xmlns:x='http://schemas.microsoft.com/winfx/2006/xaml' TargetType='ScrollBar'>" +
                        "<Setter Property='Width' Value='6'/>" +
                        "<Setter Property='MinWidth' Value='6'/>" +
                        "<Setter Property='Background' Value='Transparent'/>" +
                        "<Setter Property='Margin' Value='2,6,3,6'/>" +
                        "<Setter Property='Template'>" +
                        "<Setter.Value><ControlTemplate TargetType='ScrollBar'>" +
                        "<Track Name='PART_Track' IsDirectionReversed='True' Focusable='False'>" +
                        "<Track.DecreaseRepeatButton><RepeatButton Command='ScrollBar.PageUpCommand' Opacity='0' Focusable='False'/></Track.DecreaseRepeatButton>" +
                        "<Track.IncreaseRepeatButton><RepeatButton Command='ScrollBar.PageDownCommand' Opacity='0' Focusable='False'/></Track.IncreaseRepeatButton>" +
                        "<Track.Thumb><Thumb Focusable='False'><Thumb.Template><ControlTemplate TargetType='Thumb'>" +
                        "<Border x:Name='thumbBd' Width='4' CornerRadius='2' Background='#52FFFFFF' HorizontalAlignment='Center'/>" +
                        "<ControlTemplate.Triggers><Trigger Property='IsMouseOver' Value='True'><Setter TargetName='thumbBd' Property='Background' Value='#A8FFFFFF'/></Trigger></ControlTemplate.Triggers>" +
                        "</ControlTemplate></Thumb.Template></Thumb></Track.Thumb>" +
                        "</Track></ControlTemplate></Setter.Value></Setter></Style>";
                    sbStyle = System.Windows.Markup.XamlReader.Parse(xaml) as Style;
                    if (sbStyle != null)
                    {
                        sbStyle.Seal();
                        lock (_scrollStyleSync)
                        {
                            if (_cachedGlassScrollStyle == null)
                            {
                                _cachedGlassScrollStyle = sbStyle;
                                _cachedGlassScrollDispatcher = disp;
                            }
                        }
                    }
                }
                if (sbStyle != null) sv.Resources[typeof(ScrollBar)] = sbStyle;
            }
            catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.ApplyGlassScrollViewerStyle", diagEx); }
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct AccentPolicy
        {
            public int AccentState;
            public int AccentFlags;
            public uint GradientColor;
            public int AnimationId;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct WindowCompositionAttributeData
        {
            public int Attribute;
            public IntPtr Data;
            public int SizeOfData;
        }

        [DllImport("user32.dll")]
        private static extern int SetWindowCompositionAttribute(IntPtr hwnd, ref WindowCompositionAttributeData data);

        [DllImport("dwmapi.dll")]
        private static extern int DwmSetWindowAttribute(IntPtr hwnd, int dwAttribute, ref int pvAttribute, int cbAttribute);

        [DllImport("user32.dll")]
        private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);

        [DllImport("dwmapi.dll")]
        private static extern int DwmFlush();

        public static LiquidGlassTier TryApplyDwmBackdrop(Window window, bool enableBlur, uint abgrTint)
        {
            if (window == null) return LiquidGlassTier.TransparentFallback;
            try
            {
                IntPtr hwnd = new WindowInteropHelper(window).Handle;
                if (hwnd == IntPtr.Zero) return LiquidGlassTier.TransparentFallback;
                try
                {
                    int pref = DWMWCP_ROUND;
                    DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, ref pref, sizeof(int));
                }
                catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.TryApplyDwmBackdrop", diagEx); }
                if (!enableBlur || window.AllowsTransparency)
                    return enableBlur ? LiquidGlassTier.Reduced : LiquidGlassTier.TransparentFallback;

                // Prefer native Win11 DWMWA_SYSTEMBACKDROP_TYPE / Acrylic via DeskPilot.NativeGlass.dll
                if (NativeGlassInterop.IsAvailable)
                {
                    int nativeBackdrop = NativeGlassInterop.TryApplyDwmBackdrop(hwnd, 3, DWMWCP_ROUND, -1, abgrTint);
                    if (nativeBackdrop > 0) return LiquidGlassTier.Full;
                }

                var policy = new AccentPolicy
                {
                    AccentState = ACCENT_ENABLE_ACRYLICBLURBEHIND,
                    AccentFlags = 2,
                    GradientColor = abgrTint,
                    AnimationId = 0
                };
                int size = Marshal.SizeOf(typeof(AccentPolicy));
                IntPtr ptr = Marshal.AllocHGlobal(size);
                try
                {
                    Marshal.StructureToPtr(policy, ptr, false);
                    var data = new WindowCompositionAttributeData { Attribute = WCA_ACCENT_POLICY, Data = ptr, SizeOfData = size };
                    if (SetWindowCompositionAttribute(hwnd, ref data) != 0) return LiquidGlassTier.Full;
                    policy.AccentState = ACCENT_ENABLE_BLURBEHIND;
                    Marshal.StructureToPtr(policy, ptr, false);
                    if (SetWindowCompositionAttribute(hwnd, ref data) != 0) return LiquidGlassTier.Reduced;
                }
                finally { Marshal.FreeHGlobal(ptr); }
            }
            catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.TryApplyDwmBackdrop", diagEx); }
            return LiquidGlassTier.TransparentFallback;
        }

        public static void ClearDwmBackdrop(Window window)
        {
            if (window == null) return;
            try
            {
                IntPtr hwnd = new WindowInteropHelper(window).Handle;
                if (hwnd == IntPtr.Zero) return;
                var policy = new AccentPolicy { AccentState = ACCENT_DISABLED };
                int size = Marshal.SizeOf(typeof(AccentPolicy));
                IntPtr ptr = Marshal.AllocHGlobal(size);
                try
                {
                    Marshal.StructureToPtr(policy, ptr, false);
                    var data = new WindowCompositionAttributeData { Attribute = WCA_ACCENT_POLICY, Data = ptr, SizeOfData = size };
                    SetWindowCompositionAttribute(hwnd, ref data);
                }
                finally { Marshal.FreeHGlobal(ptr); }
            }
            catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.ClearDwmBackdrop", diagEx); }
        }

        /// <summary>
        /// Single-layer anisotropic liquid-mercury specular rim for fallback/dragging glass shells.
        /// </summary>
        public static WpfBrush BuildCrystalRimBrush(double intensity = 1.0)
        {
            byte aPeak = (byte)Math.Min(255, (int)Math.Round(240 * intensity));
            byte aMid = (byte)Math.Min(255, (int)Math.Round(55 * intensity));
            byte aOpp = (byte)Math.Min(255, (int)Math.Round(185 * intensity));
            var rim = new LinearGradientBrush { StartPoint = new WpfPoint(0.0, 0.0), EndPoint = new WpfPoint(1.0, 1.0) };
            rim.GradientStops.Add(new GradientStop(WpfColor.FromArgb(aPeak, 255, 255, 255), 0.0));
            rim.GradientStops.Add(new GradientStop(WpfColor.FromArgb(aMid, 225, 240, 255), 0.34));
            rim.GradientStops.Add(new GradientStop(WpfColor.FromArgb((byte)(aMid / 2), 255, 255, 255), 0.54));
            rim.GradientStops.Add(new GradientStop(WpfColor.FromArgb(aOpp, 240, 248, 255), 1.0));
            rim.Freeze();
            return rim;
        }


        public static SurfaceHost CreateSurface(string materialStyle, double cornerRadius, double opacity, UIElement child, bool enableHoverCaustic = true, bool includeShadowGutter = true)
        {
            return new SurfaceHost(materialStyle, cornerRadius, opacity, child, enableHoverCaustic, includeShadowGutter);
        }
    }
}