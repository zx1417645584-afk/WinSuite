using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Effects;
using System.Windows.Shapes;
using System.Windows.Threading;

namespace DeskPilot
{
    public struct ZonePixelRect
    {
        public int FrameLeft;
        public int FrameTop;
        public int FrameWidth;
        public int FrameHeight;
        public int ContentLeft;
        public int ContentTop;
        public int StepX;
        public int StepY;
        public int HeaderHeight;
        public bool HeaderAtBottom;
    }

    /// <summary>
    /// High-aesthetic, ZERO-MUDDY-VEIL, OS kernel click-through (WS_EX_TRANSPARENT) Desktop Zone Frame
    /// sharing a single global reusable 24px draggable header handle across all desktop zones:
    /// - Icon body stays 100% WS_EX_TRANSPARENT -> native icons are NEVER blocked in any style.
    /// - Hovering any zone's 24px title strip dynamically docks the single shared ZoneDragHandleWindow over it.
    /// - Pressing &amp; dragging glides the zone + icons live cell-by-cell at VSync and commits in background.
    /// </summary>
    public class ZoneFrameWindow : Window
    {
        private readonly Grid _root;
        private readonly LiquidGlassShaderEffect _gpuZoneShader;
        private readonly bool _useNativeDComp;
        private IntPtr _nativeZoneHost;
        private IntPtr _nativeZoneHwnd;
        private bool _nativeDCompVisible;
        private bool _nativeDCompGlassRendered;
        private int _lastDCompPosX = int.MinValue;
        private int _lastDCompPosY = int.MinValue;
        internal static bool ForceWpfFallbackForTest { get; set; }
        private System.Windows.Shapes.Rectangle _gpuZoneRect;
        private Border _gpuZoneBodyTint;
        private Border _vectorFallbackOuter;
        private Border _vectorFallbackInner;
        private bool _gpuZoneSubscribed;
        private bool _gpuZoneEnabled;
        private bool _isClosed;
        private bool _quickHidden;
        private string _currentStyle;
        private double _dpiX = 1.0;
        private double _dpiY = 1.0;
        private double _liveFrameLeftPx;
        private double _liveFrameTopPx;
        private bool _headerAtBottom;
        private double _headerDip = 24.0;
        private string _lastRenderSignature;
        private DesktopZoneConfig _zoneConfig;
        private DesktopMetrics _metrics;
        private readonly Action<string> _onDragCommitted;
        private static int _testInteracting;

        internal double HeaderDipLeft { get; private set; }
        internal double HeaderDipTop { get; private set; }
        internal double HeaderDipW { get; private set; }
        internal double HeaderDipH { get; private set; }
        internal int HeaderPxLeft { get; private set; }
        internal int HeaderPxTop { get; private set; }
        internal int HeaderPxRight { get; private set; }
        internal int HeaderPxBottom { get; private set; }
        internal DesktopZoneConfig ZoneConfig { get { return _zoneConfig; } }
        internal DesktopMetrics ZoneMetrics { get { return _metrics; } }
        internal Action<string> DragCommittedCallback { get { return _onDragCommitted; } }
        internal bool IsQuickHidden { get { return _quickHidden; } }

        public string ZoneId { get; private set; }
        internal int VisualRebuildCount { get; private set; }
        internal bool IsNativeDCompActive
        {
            get { return _useNativeDComp && _nativeZoneHost != IntPtr.Zero; }
        }
        internal bool IsFrameVisibleForOverlay
        {
            get { return _useNativeDComp ? _nativeDCompVisible : IsVisible; }
        }
        internal bool IsGpuZoneVisible
        {
            get
            {
                if (_useNativeDComp) return _nativeDCompGlassRendered;
                return _gpuZoneRect != null && _gpuZoneRect.Visibility == Visibility.Visible;
            }
        }

        private static readonly DropShadowEffect _sharedTextShadow;
        private static readonly Brush _sharedFadeLineBrush;
        private static readonly Brush _sharedAurRim;
        private static readonly Brush _sharedAurInner;
        private static readonly Brush _sharedCryRim;
        private static readonly Brush _sharedLiquidRim;
        private static readonly Brush _sharedCryInner;
        private static readonly Brush _sharedLiquidOuterBg;
        private static readonly Brush _sharedObsidianBg;
        private static readonly Brush _sharedObsidianRim;
        private static readonly Brush _sharedZoneBodyTintLiquid;
        private static readonly Brush _sharedZoneBodyTintCrystal;
        private static readonly Brush _sharedZoneBodyTintAurora;

        static ZoneFrameWindow()
        {
            var sh = new DropShadowEffect { Color = Colors.Black, BlurRadius = 6, ShadowDepth = 1, Opacity = 0.72 };
            sh.Freeze();
            _sharedTextShadow = sh;

            _sharedFadeLineBrush = MakeFadeBrush(UiTheme.ParseHex("#FFFFFF", 115), UiTheme.ParseHex("#FFFFFF", 18));

            var aurRim = new LinearGradientBrush { StartPoint = new Point(0.0, 0.0), EndPoint = new Point(1.0, 1.0) };
            aurRim.GradientStops.Add(new GradientStop(Color.FromArgb(235, 110, 231, 255), 0.0));
            aurRim.GradientStops.Add(new GradientStop(Color.FromArgb(95, 167, 139, 250), 0.42));
            aurRim.GradientStops.Add(new GradientStop(Color.FromArgb(55, 255, 255, 255), 0.58));
            aurRim.GradientStops.Add(new GradientStop(Color.FromArgb(210, 56, 189, 248), 1.0));
            aurRim.Freeze();
            _sharedAurRim = aurRim;

            var aurInner = new LinearGradientBrush { StartPoint = new Point(0.0, 0.0), EndPoint = new Point(1.0, 1.0) };
            aurInner.GradientStops.Add(new GradientStop(Color.FromArgb(44, 165, 243, 252), 0.0));
            aurInner.GradientStops.Add(new GradientStop(Color.FromArgb(10, 196, 181, 253), 0.5));
            aurInner.GradientStops.Add(new GradientStop(Color.FromArgb(32, 125, 211, 252), 1.0));
            aurInner.Freeze();
            _sharedAurInner = aurInner;

            _sharedCryRim = LiquidGlassChrome.BuildCrystalRimBrush(1.05);
            _sharedLiquidRim = LiquidGlassChrome.BuildCrystalRimBrush(0.96);

            var cryInner = new LinearGradientBrush { StartPoint = new Point(0.0, 0.0), EndPoint = new Point(1.0, 1.0) };
            cryInner.GradientStops.Add(new GradientStop(Color.FromArgb(46, 255, 255, 255), 0.0));
            cryInner.GradientStops.Add(new GradientStop(Color.FromArgb(8, 226, 240, 255), 0.48));
            cryInner.GradientStops.Add(new GradientStop(Color.FromArgb(32, 240, 249, 255), 1.0));
            cryInner.Freeze();
            _sharedCryInner = cryInner;

            var loBg = new SolidColorBrush(Color.FromArgb(24, 255, 255, 255));
            loBg.Freeze();
            _sharedLiquidOuterBg = loBg;

            var obsBg = new SolidColorBrush(Color.FromArgb(46, 12, 16, 26));
            obsBg.Freeze();
            _sharedObsidianBg = obsBg;

            _sharedObsidianRim = LiquidGlassChrome.BuildCrystalRimBrush(0.65);

            var zLiq = new LinearGradientBrush(
                Color.FromArgb(14, 210, 232, 255),
                Color.FromArgb(6, 170, 205, 255),
                new Point(0, 0), new Point(1, 1));
            zLiq.Freeze();
            _sharedZoneBodyTintLiquid = zLiq;

            var zCry = new LinearGradientBrush(
                Color.FromArgb(9, 230, 244, 255),
                Color.FromArgb(4, 200, 226, 255),
                new Point(0, 0), new Point(1, 1));
            zCry.Freeze();
            _sharedZoneBodyTintCrystal = zCry;

            var zAur = new LinearGradientBrush(
                Color.FromArgb(22, 125, 211, 252),
                Color.FromArgb(10, 167, 139, 250),
                new Point(0, 0), new Point(1, 1));
            zAur.Freeze();
            _sharedZoneBodyTintAurora = zAur;
        }

        public static bool AnyInteracting
        {
            get { return Thread.VolatileRead(ref _testInteracting) > 0 || ZoneDragHandleWindow.AnyInteracting; }
        }

        internal static void SetTestInteracting(bool active)
        {
            Interlocked.Exchange(ref _testInteracting, active ? 1 : 0);
        }

        internal static void SetGlobalSuspended(bool suspended)
        {
            ZoneDragHandleWindow.SetGlobalSuspended(suspended);
        }

        internal static int ActiveDragHandleWindowCount
        {
            get { return ZoneDragHandleWindow.ActiveInstanceCount; }
        }

        internal static bool TryAttachSharedDragHandleForTest(ZoneFrameWindow frame)
        {
            return ZoneDragHandleWindow.AttachToFrameForTest(frame);
        }

        public ZoneFrameWindow(
            DesktopZoneConfig zone,
            ZonePixelRect rect,
            DesktopMetrics metrics,
            int itemCount,
            string style,
            Action<string> onLiveMoved,
            Action<string> onDragCommitted)
        {
            ZoneId = zone.Id;
            _onDragCommitted = onDragCommitted;

            WindowStyle = WindowStyle.None;
            AllowsTransparency = true;
            Background = Brushes.Transparent;
            ShowInTaskbar = false;
            ResizeMode = ResizeMode.NoResize;
            Topmost = false;
            ShowActivated = false;
            IsHitTestVisible = false;

            TextOptions.SetTextFormattingMode(this, TextFormattingMode.Display);

            if (!ForceWpfFallbackForTest && NativeGlassInterop.IsZoneDCompSupported)
            {
                _nativeZoneHost = NativeGlassInterop.CreateZoneDCompHost();
                if (_nativeZoneHost != IntPtr.Zero)
                {
                    _nativeZoneHwnd = NativeGlassInterop.GetZoneDCompHwnd(_nativeZoneHost);
                    if (_nativeZoneHwnd != IntPtr.Zero)
                    {
                        _useNativeDComp = true;
                        Win32Desktop.RegisterDesktopOverlay(_nativeZoneHwnd);
                    }
                    else
                    {
                        NativeGlassInterop.DestroyZoneDCompHost(_nativeZoneHost);
                        _nativeZoneHost = IntPtr.Zero;
                    }
                }
            }

            if (!_useNativeDComp)
            {
                _root = new Grid { Background = Brushes.Transparent, ClipToBounds = false };
                Content = _root;
                _gpuZoneShader = LiquidGlassShaderEffect.IsZoneSupported ? new LiquidGlassShaderEffect(true) : null;
                // Kernel-level click-through + locked strictly to Desktop bottom layer!
                Win32Desktop.PinClickThroughFrameToDesktop(this);
            }

            ZoneDragHandleWindow.RegisterFrame(this);
            UpdateVisual(zone, rect, metrics, itemCount, style);

            Closed += delegate
            {
                _isClosed = true;
                ReleaseGpuSubscription();
                if (_useNativeDComp)
                {
                    if (_nativeZoneHwnd != IntPtr.Zero)
                    {
                        Win32Desktop.UnregisterDesktopOverlay(_nativeZoneHwnd);
                        _nativeZoneHwnd = IntPtr.Zero;
                    }
                    if (_nativeZoneHost != IntPtr.Zero)
                    {
                        NativeGlassInterop.DestroyZoneDCompHost(_nativeZoneHost);
                        _nativeZoneHost = IntPtr.Zero;
                    }
                    _nativeDCompVisible = false;
                }
                ZoneDragHandleWindow.UnregisterFrame(this);
            };
        }

        internal IntPtr GetFrameHwnd()
        {
            if (_useNativeDComp) return _nativeZoneHwnd;
            try { return new System.Windows.Interop.WindowInteropHelper(this).Handle; }
            catch { return IntPtr.Zero; }
        }

        public void ShowWithHandle()
        {
            if (_useNativeDComp)
            {
                _quickHidden = false;
                if (!_nativeDCompVisible && _nativeZoneHost != IntPtr.Zero)
                {
                    if (_nativeZoneHwnd != IntPtr.Zero)
                        Win32Desktop.EnsureWindowAboveDesktop(_nativeZoneHwnd, true);
                    _nativeDCompVisible = true;
                    NativeGlassInterop.SetZoneDCompVisible(_nativeZoneHost, true);
                }
                ZoneDragHandleWindow.SyncGlobalAvailability();
                return;
            }
            if (!IsVisible) Show();
            _quickHidden = false;
            ZoneDragHandleWindow.SyncGlobalAvailability();
        }

        /// <summary>
        /// Instant 0.2ms visibility toggle for desktop double-click QuickHide (zero HWND teardown/rebuild lag!).
        /// Pass syncZOrder=false when caller performs a single batched SyncDesktopOverlaysZOrder across all frames.
        /// </summary>
        public void SetQuickHidden(bool hidden, bool syncZOrder = true)
        {
            try
            {
                _quickHidden = hidden;
                if (_useNativeDComp)
                {
                    bool wantVis = !hidden;
                    if (_nativeDCompVisible != wantVis && _nativeZoneHost != IntPtr.Zero)
                    {
                        if (wantVis && _nativeZoneHwnd != IntPtr.Zero)
                            Win32Desktop.EnsureWindowAboveDesktop(_nativeZoneHwnd, true);
                        _nativeDCompVisible = wantVis;
                        NativeGlassInterop.SetZoneDCompVisible(_nativeZoneHost, wantVis);
                    }
                    if (hidden) ZoneDragHandleWindow.OnFrameHidden(this);
                    else ZoneDragHandleWindow.SyncGlobalAvailability();
                    if (!hidden && syncZOrder) EnsureDesktopZOrder();
                    return;
                }
                Visibility v = hidden ? Visibility.Hidden : Visibility.Visible;
                if (Visibility != v) Visibility = v;
                if (hidden) ZoneDragHandleWindow.OnFrameHidden(this);
                else ZoneDragHandleWindow.SyncGlobalAvailability();
                if (!hidden && syncZOrder) EnsureDesktopZOrder();
            }
            catch (Exception diagEx) { DiagLog.Swallow("ZoneFrameWindow.SetQuickHidden", diagEx); }
        }

        public void EnsureDesktopZOrder()
        {
            try
            {
                IntPtr fh = GetFrameHwnd();
                if (fh != IntPtr.Zero) Win32Desktop.EnsureWindowAboveDesktop(fh);
                ZoneDragHandleWindow.EnsureBoundHandleZOrder(this);
            }
            catch (Exception diagEx) { DiagLog.Swallow("ZoneFrameWindow.EnsureDesktopZOrder", diagEx); }
        }

        internal void CollectOverlayHandles(List<IntPtr> target)
        {
            if (target == null || _quickHidden) return;
            try
            {
                IntPtr fh = GetFrameHwnd();
                if (fh != IntPtr.Zero) target.Add(fh);
                ZoneDragHandleWindow.CollectSharedHandleIfVisible(target);
            }
            catch (Exception diagEx) { DiagLog.Swallow("ZoneFrameWindow.CollectOverlayHandles", diagEx); }
        }

        private void ResolveEffectiveDpi(DesktopMetrics metrics, out double dpiX, out double dpiY)
        {
            dpiX = metrics.DpiScaleX > 0.1 ? metrics.DpiScaleX : 1.0;
            dpiY = metrics.DpiScaleY > 0.1 ? metrics.DpiScaleY : 1.0;
            try
            {
                var src = PresentationSource.FromVisual(this);
                if (src != null && src.CompositionTarget != null)
                {
                    var m = src.CompositionTarget.TransformToDevice;
                    if (m.M11 >= 0.5 && m.M11 <= 4.0) dpiX = m.M11;
                    if (m.M22 >= 0.5 && m.M22 <= 4.0) dpiY = m.M22;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("ZoneFrameWindow.ResolveEffectiveDpi", diagEx); }
        }

        private void UpdateHeaderBounds(DesktopZoneConfig zone, ZonePixelRect rect, DesktopMetrics metrics, double dipLeft, double dipTop, double dipW, double dipH, double dpiX, double dpiY)
        {
            _zoneConfig = zone;
            _metrics = metrics;
            HeaderDipLeft = dipLeft;
            HeaderDipTop = rect.HeaderAtBottom ? (dipTop + dipH - _headerDip) : dipTop;
            HeaderDipW = dipW;
            HeaderDipH = _headerDip;

            HeaderPxLeft = (int)Math.Floor(HeaderDipLeft * dpiX);
            HeaderPxTop = (int)Math.Floor(HeaderDipTop * dpiY);
            HeaderPxRight = (int)Math.Ceiling((HeaderDipLeft + HeaderDipW) * dpiX);
            HeaderPxBottom = (int)Math.Ceiling((HeaderDipTop + HeaderDipH) * dpiY);
        }

        public void UpdateVisual(DesktopZoneConfig zone, ZonePixelRect rect, DesktopMetrics metrics, int itemCount, string style)
        {
            if (ZoneDragHandleWindow.IsFrameInteracting(this)) return;
            ZoneId = zone.Id;
            if (string.IsNullOrEmpty(style)) style = "liquid";

            double dpiX, dpiY;
            ResolveEffectiveDpi(metrics, out dpiX, out dpiY);
            _dpiX = dpiX;
            _dpiY = dpiY;
            metrics.DpiScaleX = dpiX;
            metrics.DpiScaleY = dpiY;
            _currentStyle = style;
            _headerAtBottom = rect.HeaderAtBottom;

            double dipLeft = rect.FrameLeft / dpiX;
            double dipTop = rect.FrameTop / dpiY;
            double dipW = Math.Max(80, rect.FrameWidth / dpiX);
            double dipH = Math.Max(80, rect.FrameHeight / dpiY);

            string renderSig = string.Format("{0}|{1}|{2}|{3},{4},{5},{6},{7},{8}|{9}|{10}|{11},{12}",
                ZoneId ?? "",
                zone.Name ?? "",
                zone.Accent ?? "",
                rect.FrameLeft, rect.FrameTop, rect.FrameWidth, rect.FrameHeight, rect.HeaderHeight, rect.HeaderAtBottom ? 1 : 0,
                itemCount,
                style,
                Math.Round(dpiX * 1000.0),
                Math.Round(dpiY * 1000.0));
            if (string.Equals(_lastRenderSignature, renderSig, StringComparison.Ordinal) && (_useNativeDComp || (_root != null && _root.Children.Count > 0)))
            {
                UpdateHeaderBounds(zone, rect, metrics, dipLeft, dipTop, dipW, dipH, dpiX, dpiY);
                ZoneDragHandleWindow.SyncIfBound(this);
                if (_useNativeDComp)
                {
                    if (_gpuZoneEnabled && (_lastDCompPosX != rect.FrameLeft || _lastDCompPosY != rect.FrameTop || (!_nativeDCompGlassRendered && SharedWallpaperTextureHub.HasTexture)))
                        UpdateGpuRectForScreenPxCore(rect.FrameLeft, rect.FrameTop, false);
                }
                else if (_gpuZoneEnabled)
                {
                    UpdateGpuRectForScreenPxCore(rect.FrameLeft, rect.FrameTop, false);
                }
                return;
            }
            _lastRenderSignature = renderSig;
            VisualRebuildCount++;

            _liveFrameLeftPx = rect.FrameLeft;
            _liveFrameTopPx = rect.FrameTop;
            Left = dipLeft;
            Top = dipTop;
            Width = dipW;
            Height = dipH;

            if (_useNativeDComp)
            {
                bool isLiquidSkin = (style == "liquid" || style == "aurora" || style == "crystal");
                _gpuZoneEnabled = isLiquidSkin;
                if (isLiquidSkin) EnsureGpuSubscription();
                else ReleaseGpuSubscription();

                bool hasTex = isLiquidSkin && SharedWallpaperTextureHub.HasTexture;
                if (hasTex)
                {
                    SharedWallpaperTextureHub.EnsureStaticPipelineWarmForInteraction();
                }
                var accCol = UiTheme.ParseHex(zone.Accent, 235);
                uint accentArgb = ((uint)accCol.A << 24) | ((uint)accCol.R << 16) | ((uint)accCol.G << 8) | accCol.B;
                var spec = new NativeGlassInterop.DpZoneRenderSpec
                {
                    FrameLeftPx = rect.FrameLeft,
                    FrameTopPx = rect.FrameTop,
                    FrameWidthPx = Math.Max(40, rect.FrameWidth),
                    FrameHeightPx = Math.Max(40, rect.FrameHeight),
                    HeaderHeightPx = Math.Max(16, (int)Math.Round(_headerDip * dpiY)),
                    HeaderAtBottom = rect.HeaderAtBottom ? 1 : 0,
                    ItemCount = itemCount,
                    SkinCode = NativeGlassInterop.EncodeZoneSkinCode(style),
                    AccentArgb = accentArgb,
                    DpiScaleX = (float)dpiX,
                    DpiScaleY = (float)dpiY,
                    HasWallpaperTex = hasTex ? 1 : 0
                };
                NativeGlassInterop.UpdateZoneDCompHost(_nativeZoneHost, ref spec, zone.Name ?? "");
                _lastDCompPosX = rect.FrameLeft;
                _lastDCompPosY = rect.FrameTop;
                _nativeDCompGlassRendered = NativeGlassInterop.HasZoneDCompGlassBody(_nativeZoneHost);
                UpdateHeaderBounds(zone, rect, metrics, dipLeft, dipTop, dipW, dipH, dpiX, dpiY);
                ZoneDragHandleWindow.SyncIfBound(this);
                return;
            }

            _root.Children.Clear();
            _root.RowDefinitions.Clear();

            double headerDip = 24;
            if (rect.HeaderAtBottom)
            {
                _root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
                _root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(headerDip) });
            }
            else
            {
                _root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(headerDip) });
                _root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
            }

            int titleRow = rect.HeaderAtBottom ? 1 : 0;
            int bodyRow = rect.HeaderAtBottom ? 0 : 1;

            // 1. Weightless Floating Title Bar
            var titleGrid = new Grid
            {
                Margin = new Thickness(4, 0, 4, rect.HeaderAtBottom ? 0 : 3),
                VerticalAlignment = rect.HeaderAtBottom ? VerticalAlignment.Bottom : VerticalAlignment.Center
            };
            titleGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            titleGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            titleGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var textShadow = _sharedTextShadow;

            var labelStack = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                VerticalAlignment = VerticalAlignment.Center
            };

            labelStack.Children.Add(new Ellipse
            {
                Width = 6,
                Height = 6,
                Fill = UiTheme.BrushHex(zone.Accent, 235),
                Margin = new Thickness(0, 0, 7, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Effect = textShadow
            });

            labelStack.Children.Add(new TextBlock
            {
                Text = zone.Name,
                FontSize = 12,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.BrushHex("#FFFFFF", 242),
                VerticalAlignment = VerticalAlignment.Center,
                Effect = textShadow
            });

            Grid.SetColumn(labelStack, 0);
            titleGrid.Children.Add(labelStack);

            var fadeLine = new Border
            {
                Height = 1,
                Margin = new Thickness(10, 1, 10, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Background = _sharedFadeLineBrush
            };
            Grid.SetColumn(fadeLine, 1);
            titleGrid.Children.Add(fadeLine);

            var countTxt = new TextBlock
            {
                Text = string.Format("{0}", itemCount),
                FontSize = 10.5,
                FontWeight = FontWeights.Medium,
                Foreground = UiTheme.BrushHex("#FFFFFF", 185),
                VerticalAlignment = VerticalAlignment.Center,
                Effect = textShadow
            };
            Grid.SetColumn(countTxt, 2);
            titleGrid.Children.Add(countTxt);

            Grid.SetRow(titleGrid, titleRow);
            _root.Children.Add(titleGrid);

            // 2. Clean 100% Transparent Icon Area Frame (or real-time 144Hz GPU Hollow Liquid Glass!)
            _gpuZoneRect = null;
            _gpuZoneBodyTint = null;
            _vectorFallbackOuter = null;
            _vectorFallbackInner = null;
            _gpuZoneEnabled = false;

            if (style != "minimal")
            {
                var bodyGrid = new Grid();
                Grid.SetRow(bodyGrid, bodyRow);

                if (style == "liquid" || style == "aurora" || style == "crystal")
                {
                    Brush outerRim;
                    Brush innerGlow;
                    if (style == "aurora")
                    {
                        outerRim = _sharedAurRim;
                        innerGlow = _sharedAurInner;
                    }
                    else
                    {
                        outerRim = (style == "crystal") ? _sharedCryRim : _sharedLiquidRim;
                        innerGlow = _sharedCryInner;
                    }

                    if (_gpuZoneShader != null)
                    {
                        _gpuZoneEnabled = true;
                        _gpuZoneShader.ApplySkin(style, false);

                        _gpuZoneBodyTint = new Border
                        {
                            CornerRadius = new CornerRadius(20),
                            Background = (style == "aurora") ? _sharedZoneBodyTintAurora
                                : ((style == "crystal") ? _sharedZoneBodyTintCrystal : _sharedZoneBodyTintLiquid),
                            IsHitTestVisible = false,
                            Visibility = Visibility.Collapsed
                        };
                        bodyGrid.Children.Add(_gpuZoneBodyTint);

                        _gpuZoneRect = new System.Windows.Shapes.Rectangle
                        {
                            Fill = Brushes.White,
                            IsHitTestVisible = false,
                            SnapsToDevicePixels = false,
                            Visibility = Visibility.Collapsed,
                            Effect = _gpuZoneShader
                        };
                        bodyGrid.Children.Add(_gpuZoneRect);
                    }

                    _vectorFallbackOuter = new Border
                    {
                        CornerRadius = new CornerRadius(18),
                        BorderBrush = outerRim,
                        BorderThickness = new Thickness(1.25),
                        Background = _sharedLiquidOuterBg,
                        IsHitTestVisible = false
                    };
                    bodyGrid.Children.Add(_vectorFallbackOuter);

                    _vectorFallbackInner = new Border
                    {
                        Margin = new Thickness(1.25),
                        CornerRadius = new CornerRadius(16.75),
                        BorderBrush = innerGlow,
                        BorderThickness = new Thickness(0.75),
                        Background = Brushes.Transparent,
                        IsHitTestVisible = false
                    };
                    bodyGrid.Children.Add(_vectorFallbackInner);

                    if (_gpuZoneEnabled)
                    {
                        EnsureGpuSubscription();
                        UpdateGpuRectForScreenPx(rect.FrameLeft, rect.FrameTop);
                    }
                }
                else if (style == "obsidian")
                {
                    bodyGrid.Children.Add(new Border
                    {
                        CornerRadius = new CornerRadius(16),
                        Background = _sharedObsidianBg,
                        BorderBrush = _sharedObsidianRim,
                        BorderThickness = new Thickness(1.1)
                    });
                }
                else if (style == "hairline")
                {
                    bodyGrid.Children.Add(new Border
                    {
                        CornerRadius = new CornerRadius(14),
                        Background = Brushes.Transparent,
                        BorderBrush = UiTheme.BrushHex("#FFFFFF", 82),
                        BorderThickness = new Thickness(1)
                    });
                }
                else if (style == "frosted")
                {
                    bodyGrid.Children.Add(new Border
                    {
                        CornerRadius = new CornerRadius(14),
                        Background = UiTheme.BrushHex("#FFFFFF", 16),
                        BorderBrush = UiTheme.BrushHex("#FFFFFF", 95),
                        BorderThickness = new Thickness(1)
                    });
                }
                else
                {
                    bodyGrid.Children.Add(new Border
                    {
                        CornerRadius = new CornerRadius(14),
                        Background = Brushes.Transparent,
                        BorderBrush = UiTheme.BrushHex("#FFFFFF", 56),
                        BorderThickness = new Thickness(1)
                    });

                    Brush cornerBrush = UiTheme.BrushHex("#FFFFFF", 205);
                    double len = 14;
                    double rad = 14;
                    double thick = 2;

                    bodyGrid.Children.Add(MakeCornerBracket(HorizontalAlignment.Left, VerticalAlignment.Top, len, thick, new CornerRadius(rad, 0, 0, 0), new Thickness(thick, thick, 0, 0), cornerBrush));
                    bodyGrid.Children.Add(MakeCornerBracket(HorizontalAlignment.Right, VerticalAlignment.Top, len, thick, new CornerRadius(0, rad, 0, 0), new Thickness(0, thick, thick, 0), cornerBrush));
                    bodyGrid.Children.Add(MakeCornerBracket(HorizontalAlignment.Left, VerticalAlignment.Bottom, len, thick, new CornerRadius(0, 0, 0, rad), new Thickness(thick, 0, 0, thick), cornerBrush));
                    bodyGrid.Children.Add(MakeCornerBracket(HorizontalAlignment.Right, VerticalAlignment.Bottom, len, thick, new CornerRadius(0, 0, rad, 0), new Thickness(0, 0, thick, thick), cornerBrush));
                }

                _root.Children.Add(bodyGrid);
            }
            if (!_gpuZoneEnabled) ReleaseGpuSubscription();

            UpdateHeaderBounds(zone, rect, metrics, dipLeft, dipTop, dipW, dipH, dpiX, dpiY);
            ZoneDragHandleWindow.SyncIfBound(this);
        }

        private void EnsureGpuSubscription()
        {
            if (_gpuZoneSubscribed) return;
            _gpuZoneSubscribed = true;
            SharedWallpaperTextureHub.RegisterConsumer(Dispatcher);
            SharedWallpaperTextureHub.TextureUpdated += OnGpuTextureUpdated;
        }

        private void ReleaseGpuSubscription()
        {
            if (!_gpuZoneSubscribed) return;
            _gpuZoneSubscribed = false;
            SharedWallpaperTextureHub.TextureUpdated -= OnGpuTextureUpdated;
            SharedWallpaperTextureHub.UnregisterConsumer();
        }

        private void OnGpuTextureUpdated()
        {
            if (_isClosed || !_gpuZoneEnabled) return;
            if (ZoneDragHandleWindow.IsFrameInteracting(this)) return;
            if (Dispatcher.CheckAccess()) UpdateGpuRectForScreenPxCore(_liveFrameLeftPx, _liveFrameTopPx, true);
            else Dispatcher.BeginInvoke(new Action(delegate
            {
                if (!_isClosed && _gpuZoneEnabled && !ZoneDragHandleWindow.IsFrameInteracting(this))
                    UpdateGpuRectForScreenPxCore(_liveFrameLeftPx, _liveFrameTopPx, true);
            }));
        }

        internal void UpdateGpuRectForScreenPx(double frameLeftPx, double frameTopPx)
        {
            UpdateGpuRectForScreenPxCore(frameLeftPx, frameTopPx, false);
        }

        private void UpdateGpuRectForScreenPxCore(double frameLeftPx, double frameTopPx, bool fromTextureEvent)
        {
            if (_isClosed) return;
            _liveFrameLeftPx = frameLeftPx;
            _liveFrameTopPx = frameTopPx;
            if (_useNativeDComp)
            {
                if (_nativeZoneHost == IntPtr.Zero || !_gpuZoneEnabled) return;
                int targetLeftPx = (int)Math.Round(frameLeftPx);
                int targetTopPx = (int)Math.Round(frameTopPx);
                bool posChanged = targetLeftPx != _lastDCompPosX || targetTopPx != _lastDCompPosY;
                bool hasTex = SharedWallpaperTextureHub.HasTexture;

                if (!posChanged && _nativeDCompGlassRendered && !fromTextureEvent) return;
                if (fromTextureEvent && _nativeDCompGlassRendered && !NativeGlassInterop.HasPipelineWallpaperFrame) return;

                if (hasTex && (posChanged || !_nativeDCompGlassRendered))
                {
                    SharedWallpaperTextureHub.EnsureStaticPipelineWarmForInteraction();
                }

                NativeGlassInterop.UpdateZoneDCompPosition(_nativeZoneHost, targetLeftPx, targetTopPx, hasTex);
                _lastDCompPosX = targetLeftPx;
                _lastDCompPosY = targetTopPx;
                _nativeDCompGlassRendered = NativeGlassInterop.HasZoneDCompGlassBody(_nativeZoneHost);
                return;
            }
            if (!_gpuZoneEnabled || _gpuZoneShader == null || _gpuZoneRect == null) return;
            if (!SharedWallpaperTextureHub.HasTexture)
            {
                if (_gpuZoneRect.Visibility != Visibility.Collapsed) _gpuZoneRect.Visibility = Visibility.Collapsed;
                if (_gpuZoneBodyTint != null && _gpuZoneBodyTint.Visibility != Visibility.Collapsed) _gpuZoneBodyTint.Visibility = Visibility.Collapsed;
                if (_vectorFallbackOuter != null && _vectorFallbackOuter.Visibility != Visibility.Visible) _vectorFallbackOuter.Visibility = Visibility.Visible;
                if (_vectorFallbackInner != null && _vectorFallbackInner.Visibility != Visibility.Visible) _vectorFallbackInner.Visibility = Visibility.Visible;
                return;
            }

            int ox, oy, covW, covH, pxW, pxH;
            SharedWallpaperTextureHub.GetTextureGeometry(out ox, out oy, out covW, out covH, out pxW, out pxH);
            if (covW < 64 || covH < 64) return;

            double hdrPx = _headerDip * _dpiY;
            double bodyLeftPx = frameLeftPx;
            double bodyTopPx = frameTopPx + (_headerAtBottom ? 0.0 : hdrPx);
            double bodyWPx = Math.Max(40.0, Width * _dpiX);
            double bodyHPx = Math.Max(40.0, (Height - _headerDip) * _dpiY);

            _gpuZoneShader.UpdateRectPx(
                SharedWallpaperTextureHub.SharedBitmap,
                SharedWallpaperTextureHub.SharedBlurBitmap,
                bodyLeftPx, bodyTopPx, bodyWPx, bodyHPx, 20.0 * _dpiX, ox, oy, covW, covH, pxW, pxH);

            if (_gpuZoneRect.Visibility != Visibility.Visible)
            {
                _gpuZoneRect.Visibility = Visibility.Visible;
                if (_gpuZoneBodyTint != null) _gpuZoneBodyTint.Visibility = Visibility.Visible;
                if (_vectorFallbackOuter != null) _vectorFallbackOuter.Visibility = Visibility.Collapsed;
                if (_vectorFallbackInner != null) _vectorFallbackInner.Visibility = Visibility.Collapsed;
            }
        }

        private static Border MakeCornerBracket(
            HorizontalAlignment hAlign,
            VerticalAlignment vAlign,
            double size,
            double thickness,
            CornerRadius radius,
            Thickness borderThick,
            Brush brush)
        {
            return new Border
            {
                Width = size,
                Height = size,
                HorizontalAlignment = hAlign,
                VerticalAlignment = vAlign,
                CornerRadius = radius,
                BorderThickness = borderThick,
                BorderBrush = brush,
                Background = Brushes.Transparent
            };
        }

        private static LinearGradientBrush MakeFadeBrush(Color start, Color end)
        {
            var g = new LinearGradientBrush { StartPoint = new Point(0, 0.5), EndPoint = new Point(1, 0.5) };
            g.GradientStops.Add(new GradientStop(start, 0));
            g.GradientStops.Add(new GradientStop(end, 1));
            g.Freeze();
            return g;
        }
    }
}
