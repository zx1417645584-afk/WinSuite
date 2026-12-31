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
    public static partial class LiquidGlassChrome
    {
        public sealed class SurfaceHost
        {
            public Grid Root { get; private set; }
            public Border OuterShell { get; private set; }
            public Border RefractionLayer { get; private set; }
            public Border ContentPresenterHost { get; private set; }
            public Thickness ShadowMargin { get; private set; }

            private readonly Border _gpuShadowHost;
            private readonly System.Windows.Shapes.Rectangle _gpuGlassRect;
            private readonly LiquidGlassShaderEffect _gpuEffect;
            private readonly Border _fallbackAnimShell;
            private readonly ScaleTransform _gpuAnimScale = new ScaleTransform(1.0, 1.0);
            private readonly TranslateTransform _gpuAnimTranslate = new TranslateTransform();
            private readonly TransformGroup _gpuAnimTransform = new TransformGroup();
            private readonly Border _meniscusLayer;
            private readonly Border _hoverCausticLayer;
            private readonly RadialGradientBrush _causticBrush;
            private readonly bool _useShadowGutter;
            private string _style;
            private double _cornerRadius;
            private double _opacity;
            private bool _hasLiveRefraction;
            private bool _gpuActive;
            private bool _gpuSubscribed;
            private bool _gpuEnabled;
            private bool _disposed;
            private bool _animSuppressShadow;
            private Window _ownerWindow;
            private bool _ownerClosedHooked;
            private double _lastLeftDip;
            private double _lastTopDip;
            private double _lastWidthDip;
            private double _lastHeightDip;
            private bool _animBoundsActive;
            private double _animBaseW;
            private double _animBaseH;
            private double _animOffX;
            private double _animOffY;
            private double _animCardW;
            private double _animCardH;
            private double _animWinL;
            private double _animWinT;
            private double _animCornerR;
            private readonly RectangleGeometry _animClipGeo = new RectangleGeometry();
            private int _refractionSeq;
            private long _lastCausticMoveTicks;

            public SurfaceHost(string materialStyle, double cornerRadius, double opacity, UIElement child, bool enableHoverCaustic, bool includeShadowGutter = true)
            {
                _style = string.IsNullOrEmpty(materialStyle) ? "liquid" : materialStyle;
                _cornerRadius = Math.Max(0, cornerRadius);
                _opacity = Math.Max(0.25, Math.Min(1.0, opacity));
                _useShadowGutter = includeShadowGutter;
                ShadowMargin = includeShadowGutter
                    ? new Thickness(ShadowPadLeft, ShadowPadTop, ShadowPadRight, ShadowPadBottom)
                    : new Thickness(0);

                Root = new Grid { ClipToBounds = false, Background = WpfBrushes.Transparent };

                // Layer 0A (Full Root including shadow gutter): CPU SDF-refracted optical glass (used for 1-shot topmost popups)
                RefractionLayer = new Border
                {
                    CornerRadius = new CornerRadius(0),
                    IsHitTestVisible = false,
                    Opacity = 0.0,
                    SnapsToDevicePixels = false
                };
                RenderOptions.SetBitmapScalingMode(RefractionLayer, BitmapScalingMode.HighQuality);
                Root.Children.Add(RefractionLayer);

                _gpuAnimTransform.Children.Add(_gpuAnimScale);
                _gpuAnimTransform.Children.Add(_gpuAnimTranslate);

                // Layer 0B (Inset by ShadowMargin): Real-time 144 FPS GPU HLSL ShaderEffect glass + separate lightweight DropShadowEffect host
                _gpuEffect = LiquidGlassShaderEffect.IsSupported ? new LiquidGlassShaderEffect() : null;
                _gpuGlassRect = new System.Windows.Shapes.Rectangle
                {
                    Fill = WpfBrushes.White,
                    IsHitTestVisible = false,
                    SnapsToDevicePixels = false,
                    Effect = _gpuEffect
                };
                _gpuShadowHost = new Border
                {
                    Margin = ShadowMargin,
                    Background = WpfBrushes.Transparent,
                    IsHitTestVisible = false,
                    Visibility = Visibility.Collapsed,
                    Effect = _useShadowGutter ? _sharedFallbackShadow : null,
                    RenderTransform = _gpuAnimTransform,
                    Child = _gpuGlassRect
                };
                Root.Children.Add(_gpuShadowHost);

                _fallbackAnimShell = new Border
                {
                    Margin = ShadowMargin,
                    HorizontalAlignment = HorizontalAlignment.Left,
                    VerticalAlignment = VerticalAlignment.Top,
                    BorderThickness = new Thickness(1.1),
                    IsHitTestVisible = false,
                    Visibility = Visibility.Collapsed,
                    RenderTransform = _gpuAnimTransform
                };
                Root.Children.Add(_fallbackAnimShell);

                // Layer 1 (Inset by ShadowMargin): Interactive glass card bounds + content host
                OuterShell = new Border
                {
                    Margin = ShadowMargin,
                    CornerRadius = new CornerRadius(_cornerRadius),
                    BorderThickness = new Thickness(1.1),
                    ClipToBounds = false
                };

                var innerGrid = new Grid();

                // Fallback sheen layer (used only in frost mode)
                _meniscusLayer = new Border
                {
                    CornerRadius = new CornerRadius(_cornerRadius),
                    IsHitTestVisible = false
                };
                innerGrid.Children.Add(_meniscusLayer);

                // Subtle on-hover interactive caustic gleam (0% idle CPU/GPU)
                _causticBrush = new RadialGradientBrush
                {
                    RadiusX = 0.48,
                    RadiusY = 0.48,
                    GradientOrigin = new WpfPoint(0.5, 0.2),
                    Center = new WpfPoint(0.5, 0.2)
                };
                _causticBrush.GradientStops.Add(new GradientStop(WpfColor.FromArgb(44, 255, 255, 255), 0.0));
                _causticBrush.GradientStops.Add(new GradientStop(WpfColor.FromArgb(14, 215, 236, 255), 0.45));
                _causticBrush.GradientStops.Add(new GradientStop(WpfColor.FromArgb(0, 255, 255, 255), 1.0));

                _hoverCausticLayer = new Border
                {
                    CornerRadius = new CornerRadius(_cornerRadius),
                    Background = _causticBrush,
                    Opacity = 0.0,
                    IsHitTestVisible = false
                };
                innerGrid.Children.Add(_hoverCausticLayer);

                ContentPresenterHost = new Border
                {
                    Background = WpfBrushes.Transparent,
                    Child = child
                };
                innerGrid.Children.Add(ContentPresenterHost);

                OuterShell.Child = innerGrid;
                Root.Children.Add(OuterShell);

                ApplyStyle(_style, _opacity);

                if (enableHoverCaustic)
                {
                    OuterShell.MouseMove += delegate(object s, MouseEventArgs e)
                    {
                        if (_style == "minimal" || _animBoundsActive || _animSuppressShadow) return;
                        long nowTicks = Stopwatch.GetTimestamp();
                        if (_lastCausticMoveTicks != 0 && (nowTicks - _lastCausticMoveTicks) * 1000L < Stopwatch.Frequency * 16L)
                            return;
                        _lastCausticMoveTicks = nowTicks;
                        double w = OuterShell.ActualWidth;
                        double h = OuterShell.ActualHeight;
                        if (w <= 4 || h <= 4) return;
                        WpfPoint p = e.GetPosition(OuterShell);
                        WpfPoint norm = new WpfPoint(Math.Max(0, Math.Min(1, p.X / w)), Math.Max(0, Math.Min(1, p.Y / h)));
                        _causticBrush.Center = norm;
                        _causticBrush.GradientOrigin = norm;
                        _hoverCausticLayer.Opacity = _style == "liquid" ? 0.72 : 0.35;
                    };
                    OuterShell.MouseLeave += delegate { _hoverCausticLayer.Opacity = 0.0; };
                }
            }

            public void ApplyStyle(string materialStyle, double opacity)
            {
                _style = NormalizeSkin(materialStyle);
                _opacity = Math.Max(0.25, Math.Min(1.0, opacity));
                Root.Opacity = _opacity;
                if (_gpuEffect != null)
                    _gpuEffect.ApplySkin(_style, false);
                ApplyLiquidFallbackOrRefractedChrome();
            }

            private void ApplyFallbackSkinBrushes(Border target)
            {
                if (_style == "obsidian")
                {
                    var obs = new LinearGradientBrush(WpfColor.FromArgb(182, 16, 18, 26), WpfColor.FromArgb(204, 8, 10, 16), 90);
                    obs.Freeze();
                    target.Background = obs;
                    target.BorderBrush = BuildCrystalRimBrush(0.75);
                }
                else if (_style == "aurora")
                {
                    var aur = new LinearGradientBrush(WpfColor.FromArgb(44, 125, 211, 252), WpfColor.FromArgb(48, 139, 92, 246), 45);
                    aur.Freeze();
                    target.Background = aur;
                    target.BorderBrush = BuildCrystalRimBrush(1.0);
                }
                else
                {
                    var airy = new LinearGradientBrush(WpfColor.FromArgb(30, 255, 255, 255), WpfColor.FromArgb(22, 14, 18, 28), 90);
                    airy.Freeze();
                    target.Background = airy;
                    target.BorderBrush = BuildCrystalRimBrush(0.95);
                }
            }

            private void ApplyLiquidFallbackOrRefractedChrome()
            {
                bool allowShadow = _useShadowGutter && !_animSuppressShadow && !_animBoundsActive;
                if (_animBoundsActive)
                {
                    var hitBg = new SolidColorBrush(WpfColor.FromArgb(1, 0, 0, 0));
                    hitBg.Freeze();
                    OuterShell.Background = hitBg;
                    OuterShell.BorderBrush = WpfBrushes.Transparent;
                    OuterShell.BorderThickness = new Thickness(0);
                    OuterShell.Effect = null;
                    _meniscusLayer.Background = WpfBrushes.Transparent;
                    _gpuShadowHost.Effect = null;
                    RefractionLayer.Opacity = 0.0;
                    if (_hasLiveRefraction && _gpuActive)
                    {
                        _gpuShadowHost.Visibility = Visibility.Visible;
                        _fallbackAnimShell.Visibility = Visibility.Collapsed;
                    }
                    else
                    {
                        _gpuShadowHost.Visibility = Visibility.Collapsed;
                        ApplyFallbackSkinBrushes(_fallbackAnimShell);
                        _fallbackAnimShell.Visibility = Visibility.Visible;
                    }
                    return;
                }

                _fallbackAnimShell.Visibility = Visibility.Collapsed;
                if (_hasLiveRefraction)
                {
                    var hitBg = new SolidColorBrush(WpfColor.FromArgb(1, 0, 0, 0));
                    hitBg.Freeze();
                    OuterShell.Background = hitBg;
                    OuterShell.BorderBrush = WpfBrushes.Transparent;
                    OuterShell.BorderThickness = new Thickness(0);
                    OuterShell.Effect = null;
                    _meniscusLayer.Background = WpfBrushes.Transparent;
                    _gpuShadowHost.Effect = allowShadow ? _sharedFallbackShadow : null;
                    if (_gpuActive)
                    {
                        RefractionLayer.Opacity = 0.0;
                        _gpuShadowHost.Visibility = Visibility.Visible;
                    }
                    else
                    {
                        _gpuShadowHost.Visibility = Visibility.Collapsed;
                        RefractionLayer.Opacity = 1.0;
                    }
                }
                else
                {
                    ApplyFallbackSkinBrushes(OuterShell);
                    OuterShell.BorderThickness = new Thickness(1.1);
                    OuterShell.Effect = allowShadow ? _sharedFallbackShadow : null;
                    _meniscusLayer.Background = WpfBrushes.Transparent;
                    _gpuShadowHost.Effect = null;
                    _gpuShadowHost.Visibility = Visibility.Collapsed;
                    RefractionLayer.Opacity = 0.0;
                }
            }

            /// <summary>
            /// Keeps 144 FPS GPU HLSL refraction alive during drag while temporarily disabling nested DropShadowEffect
            /// offscreen blur for rock-solid frame pacing; restores shadow cleanly on mouse release.
            /// </summary>
            public void SetDraggingPreview(bool dragging)
            {
                _animSuppressShadow = dragging;
                if (dragging)
                    _hoverCausticLayer.Opacity = 0.0;
                if (_gpuActive)
                {
                    ApplyLiquidFallbackOrRefractedChrome();
                    return;
                }
                if (dragging)
                {
                    Interlocked.Increment(ref _refractionSeq);
                    _hasLiveRefraction = false;
                }
                ApplyLiquidFallbackOrRefractedChrome();
            }

            /// <summary>
            /// Prepares fixed layout geometry ONCE before a 144Hz GPU-transformed card morph animation
            /// (suppresses nested DropShadowEffect and eliminates per-frame Measure/Arrange layout passes).
            /// </summary>
            public void BeginCardAnimation(double hostCardWidthDip, double hostCardHeightDip, double cornerRadiusDip)
            {
                double baseW = Math.Max(24.0, hostCardWidthDip);
                double baseH = Math.Max(20.0, hostCardHeightDip);
                double safeR = Math.Max(4.0, Math.Min(cornerRadiusDip, Math.Min(baseW, baseH) * 0.5));

                _animBoundsActive = true;
                _animSuppressShadow = true;
                _hoverCausticLayer.Opacity = 0.0;
                _animBaseW = baseW;
                _animBaseH = baseH;

                _gpuShadowHost.HorizontalAlignment = HorizontalAlignment.Left;
                _gpuShadowHost.VerticalAlignment = VerticalAlignment.Top;
                _gpuShadowHost.Width = baseW;
                _gpuShadowHost.Height = baseH;
                _gpuShadowHost.Margin = ShadowMargin;
                _gpuShadowHost.Effect = null;

                _fallbackAnimShell.Width = baseW;
                _fallbackAnimShell.Height = baseH;
                _fallbackAnimShell.CornerRadius = new CornerRadius(safeR);

                OuterShell.HorizontalAlignment = HorizontalAlignment.Left;
                OuterShell.VerticalAlignment = VerticalAlignment.Top;
                OuterShell.Width = baseW;
                OuterShell.Height = baseH;
                OuterShell.Margin = ShadowMargin;
                OuterShell.ClipToBounds = false;
                OuterShell.Effect = null;

                if (!ReferenceEquals(ContentPresenterHost.Clip, _animClipGeo))
                    ContentPresenterHost.Clip = _animClipGeo;

                ApplyLiquidFallbackOrRefractedChrome();
            }

            /// <summary>
            /// Zero-layout, zero-nested-Effect 144 FPS animated card morphing inside a fixed-size transparent host Window!
            /// Uses pure GPU RenderTransform (ScaleTransform + TranslateTransform) + RectangleGeometry clip + live HLSL shader constants.
            /// </summary>
            public void SetAnimatedCardBounds(
                double cardOffsetLeftDip,
                double cardOffsetTopDip,
                double cardWidthDip,
                double cardHeightDip,
                double windowLeftDip,
                double windowTopDip,
                double cornerRadiusDip,
                Window ownerWindow = null)
            {
                AttachOwnerWindow(ownerWindow);
                double safeW = Math.Max(24.0, cardWidthDip);
                double safeH = Math.Max(20.0, cardHeightDip);
                double safeR = Math.Max(4.0, Math.Min(cornerRadiusDip, Math.Min(safeW, safeH) * 0.5));

                if (!_animBoundsActive || _animBaseW < 24.0 || _animBaseH < 20.0)
                {
                    BeginCardAnimation(Math.Max(safeW + cardOffsetLeftDip, safeW), Math.Max(safeH + cardOffsetTopDip, safeH), safeR);
                }

                _animOffX = cardOffsetLeftDip;
                _animOffY = cardOffsetTopDip;
                _animCardW = safeW;
                _animCardH = safeH;
                _animWinL = windowLeftDip;
                _animWinT = windowTopDip;
                _animCornerR = safeR;

                _gpuAnimScale.ScaleX = safeW / _animBaseW;
                _gpuAnimScale.ScaleY = safeH / _animBaseH;
                _gpuAnimTranslate.X = cardOffsetLeftDip;
                _gpuAnimTranslate.Y = cardOffsetTopDip;

                _animClipGeo.Rect = new WpfRect(cardOffsetLeftDip, cardOffsetTopDip, safeW, safeH);
                _animClipGeo.RadiusX = safeR;
                _animClipGeo.RadiusY = safeR;

                if (_gpuEnabled && _gpuEffect != null && SharedWallpaperTextureHub.HasTexture)
                {
                    double dpiX = 1.0, dpiY = 1.0;
                    ResolveDpi(_ownerWindow, out dpiX, out dpiY);
                    int ox, oy, covW, covH, pxW, pxH;
                    SharedWallpaperTextureHub.GetTextureGeometry(out ox, out oy, out covW, out covH, out pxW, out pxH);
                    if (covW >= 64 && covH >= 64)
                    {
                        double px = (windowLeftDip + ShadowMargin.Left + cardOffsetLeftDip) * dpiX;
                        double py = (windowTopDip + ShadowMargin.Top + cardOffsetTopDip) * dpiY;
                        _gpuEffect.UpdateRectPx(
                            SharedWallpaperTextureHub.SharedBitmap,
                            SharedWallpaperTextureHub.SharedBlurBitmap,
                            px, py, safeW * dpiX, safeH * dpiY, safeR * dpiX, ox, oy, covW, covH, pxW, pxH);
                        if (!_gpuActive || !_hasLiveRefraction)
                        {
                            _gpuActive = true;
                            _hasLiveRefraction = true;
                            ApplyLiquidFallbackOrRefractedChrome();
                        }
                        return;
                    }
                }

                // CPU fallback path: NEVER let the old static RefractionLayer stretch across the enlarged host HWND!
                if (!_gpuActive && _hasLiveRefraction)
                {
                    Interlocked.Increment(ref _refractionSeq);
                    _hasLiveRefraction = false;
                    ApplyLiquidFallbackOrRefractedChrome();
                }
            }

            public void ClearAnimatedCardBounds(double finalCornerRadiusDip = -1.0)
            {
                _animBoundsActive = false;
                _animSuppressShadow = false;
                _animBaseW = 0;
                _animBaseH = 0;
                if (finalCornerRadiusDip > 0.0)
                    _cornerRadius = finalCornerRadiusDip;

                _gpuAnimScale.ScaleX = 1.0;
                _gpuAnimScale.ScaleY = 1.0;
                _gpuAnimTranslate.X = 0.0;
                _gpuAnimTranslate.Y = 0.0;

                _gpuShadowHost.HorizontalAlignment = HorizontalAlignment.Stretch;
                _gpuShadowHost.VerticalAlignment = VerticalAlignment.Stretch;
                _gpuShadowHost.Width = double.NaN;
                _gpuShadowHost.Height = double.NaN;
                _gpuShadowHost.Margin = ShadowMargin;

                OuterShell.HorizontalAlignment = HorizontalAlignment.Stretch;
                OuterShell.VerticalAlignment = VerticalAlignment.Stretch;
                OuterShell.Width = double.NaN;
                OuterShell.Height = double.NaN;
                OuterShell.Margin = ShadowMargin;
                OuterShell.CornerRadius = new CornerRadius(_cornerRadius);
                OuterShell.ClipToBounds = false;

                _meniscusLayer.CornerRadius = new CornerRadius(_cornerRadius);
                _hoverCausticLayer.CornerRadius = new CornerRadius(_cornerRadius);
                ContentPresenterHost.Clip = null;
                ApplyLiquidFallbackOrRefractedChrome();
            }

            /// <summary>
            /// 0.001ms per-frame GPU UV constant update for 144 FPS real-time flowing drag refraction!
            /// </summary>
            public void UpdateGpuRect(double leftDip, double topDip, double widthDip, double heightDip, Window ownerWindow = null)
            {
                _lastLeftDip = leftDip;
                _lastTopDip = topDip;
                _lastWidthDip = widthDip;
                _lastHeightDip = heightDip;
                AttachOwnerWindow(ownerWindow);

                if (!_gpuEnabled || _gpuEffect == null || !SharedWallpaperTextureHub.HasTexture)
                    return;

                double cardW = widthDip - ShadowMargin.Left - ShadowMargin.Right;
                double cardH = heightDip - ShadowMargin.Top - ShadowMargin.Bottom;
                if (cardW < 24 || cardH < 20) return;

                double dpiX = 1.0, dpiY = 1.0;
                ResolveDpi(_ownerWindow, out dpiX, out dpiY);

                double px = (leftDip + ShadowMargin.Left) * dpiX;
                double py = (topDip + ShadowMargin.Top) * dpiY;
                double pw = Math.Max(24.0, cardW * dpiX);
                double ph = Math.Max(20.0, cardH * dpiY);

                int ox, oy, covW, covH, pxW, pxH;
                SharedWallpaperTextureHub.GetTextureGeometry(out ox, out oy, out covW, out covH, out pxW, out pxH);
                if (covW < 64 || covH < 64) return;

                _gpuEffect.UpdateRectPx(
                    SharedWallpaperTextureHub.SharedBitmap,
                    SharedWallpaperTextureHub.SharedBlurBitmap,
                    px, py, pw, ph, _cornerRadius * dpiX, ox, oy, covW, covH, pxW, pxH);
                if (!_gpuActive || !_hasLiveRefraction)
                {
                    _gpuActive = true;
                    _hasLiveRefraction = true;
                    ApplyLiquidFallbackOrRefractedChrome();
                }
            }

            private void AttachOwnerWindow(Window ownerWindow)
            {
                if (ownerWindow == null || _disposed) return;
                if (ReferenceEquals(_ownerWindow, ownerWindow))
                {
                    if (!_ownerClosedHooked)
                    {
                        _ownerWindow.Closed += OnOwnerClosed;
                        _ownerClosedHooked = true;
                    }
                    return;
                }
                if (_ownerWindow != null && _ownerClosedHooked)
                {
                    _ownerWindow.Closed -= OnOwnerClosed;
                    _ownerClosedHooked = false;
                }
                _ownerWindow = ownerWindow;
                _ownerWindow.Closed += OnOwnerClosed;
                _ownerClosedHooked = true;
            }

            private void EnsureGpuSubscription(Window ownerWindow)
            {
                if (_disposed) return;
                AttachOwnerWindow(ownerWindow);
                if (_gpuSubscribed) return;
                _gpuSubscribed = true;
                SharedWallpaperTextureHub.RegisterConsumer(Root.Dispatcher);
                SharedWallpaperTextureHub.TextureUpdated += OnSharedTextureUpdated;
            }

            private void ReleaseGpuSubscription(bool detachOwnerClosed = false)
            {
                if (_gpuSubscribed)
                {
                    _gpuSubscribed = false;
                    SharedWallpaperTextureHub.TextureUpdated -= OnSharedTextureUpdated;
                    SharedWallpaperTextureHub.UnregisterConsumer();
                }
                if (_gpuEffect != null)
                {
                    _gpuEffect.ClearBackdrops();
                }
                if (detachOwnerClosed && _ownerWindow != null && _ownerClosedHooked)
                {
                    _ownerWindow.Closed -= OnOwnerClosed;
                    _ownerClosedHooked = false;
                }
            }

            private void OnOwnerClosed(object sender, EventArgs e)
            {
                _disposed = true;
                _gpuEnabled = false;
                _gpuActive = false;
                _hasLiveRefraction = false;
                ReleaseGpuSubscription(detachOwnerClosed: true);
                if (_gpuGlassRect != null) _gpuGlassRect.Effect = null;
                if (RefractionLayer != null) RefractionLayer.Background = null;
                _ownerWindow = null;
            }

            private void OnSharedTextureUpdated()
            {
                if (_disposed || !_gpuEnabled) return;
                if (!_animBoundsActive && (_lastWidthDip < 24 || _lastHeightDip < 20)) return;
                var disp = Root.Dispatcher;
                if (disp == null) return;
                Action refreshAction = delegate
                {
                    if (_disposed || !_gpuEnabled) return;
                    if (_animBoundsActive)
                        SetAnimatedCardBounds(_animOffX, _animOffY, _animCardW, _animCardH, _animWinL, _animWinT, _animCornerR, _ownerWindow);
                    else
                        UpdateGpuRect(_lastLeftDip, _lastTopDip, _lastWidthDip, _lastHeightDip, _ownerWindow);
                };
                if (disp.CheckAccess()) refreshAction();
                else disp.BeginInvoke(refreshAction);
            }

            /// <summary>
            /// Captures a padded live screen backdrop patch BEFORE Show() (for topmost popups: Control Center, Launchpad)
            /// and renders 1:1 Apple/Lume SDF convex refraction + baked floating shadow + single liquid-mercury specular rim.
            /// </summary>
            public void RefreshLiveScreenBackdropExcludingSelf(double leftDip, double topDip, double widthDip, double heightDip, bool enabled, Window ownerWindow, int frostRadius = 5, bool isPopupSurface = true)
            {
                _gpuEnabled = false;
                _gpuActive = false;
                AttachOwnerWindow(ownerWindow);
                double cardW = widthDip - ShadowMargin.Left - ShadowMargin.Right;
                double cardH = heightDip - ShadowMargin.Top - ShadowMargin.Bottom;
                if (!enabled || cardW < 24 || cardH < 20)
                {
                    _hasLiveRefraction = false;
                    RefractionLayer.Background = null;
                    ApplyLiquidFallbackOrRefractedChrome();
                    return;
                }
                try
                {
                    double dpiX = 1.0, dpiY = 1.0;
                    ResolveDpi(ownerWindow, out dpiX, out dpiY);
                    double cardLeft = leftDip + ShadowMargin.Left;
                    double cardTop = topDip + ShadowMargin.Top;
                    int px = (int)Math.Round(cardLeft * dpiX);
                    int py = (int)Math.Round(cardTop * dpiY);
                    int pw = Math.Max(24, (int)Math.Round(cardW * dpiX));
                    int ph = Math.Max(20, (int)Math.Round(cardH * dpiY));
                    int sL = _useShadowGutter ? (int)Math.Round(ShadowMargin.Left * dpiX) : 0;
                    int sT = _useShadowGutter ? (int)Math.Round(ShadowMargin.Top * dpiY) : 0;
                    int sR = _useShadowGutter ? (int)Math.Round(ShadowMargin.Right * dpiX) : 0;
                    int sB = _useShadowGutter ? (int)Math.Round(ShadowMargin.Bottom * dpiY) : 0;

                    int effFrost = _style == "crystal" ? Math.Min(1, frostRadius) : frostRadius;
                    BitmapSource refracted = ownerWindow != null
                        ? TryCaptureLiveScreenExcludingSelf(ownerWindow, px, py, pw, ph, _cornerRadius * dpiX, effFrost, isPopupSurface, sL, sT, sR, sB)
                        : null;
                    if (refracted == null)
                    {
                        refracted = WallpaperRefractionSampler.RenderLiquidGlassFromScreen(
                            px, py, pw, ph, _cornerRadius * dpiX, effFrost, isPopupSurface, sL, sT, sR, sB, _style);
                    }
                    ApplyRefractedBitmap(refracted);
                }
                catch
                {
                    _hasLiveRefraction = false;
                    RefractionLayer.Background = null;
                    ApplyLiquidFallbackOrRefractedChrome();
                }
            }

            public void RefreshBackdropBeforeShow(double leftDip, double topDip, double widthDip, double heightDip, bool enabled, int frostRadius = 6, bool isPopupSurface = true)
            {
                _gpuEnabled = false;
                _gpuActive = false;
                double cardW = widthDip - ShadowMargin.Left - ShadowMargin.Right;
                double cardH = heightDip - ShadowMargin.Top - ShadowMargin.Bottom;
                if (!enabled || cardW < 24 || cardH < 24)
                {
                    _hasLiveRefraction = false;
                    RefractionLayer.Background = null;
                    ApplyLiquidFallbackOrRefractedChrome();
                    return;
                }
                try
                {
                    double dpiX = 1.0, dpiY = 1.0;
                    ResolveDpi(null, out dpiX, out dpiY);

                    double cardLeft = leftDip + ShadowMargin.Left;
                    double cardTop = topDip + ShadowMargin.Top;
                    int px = (int)Math.Round(cardLeft * dpiX);
                    int py = (int)Math.Round(cardTop * dpiY);
                    int pw = Math.Max(24, (int)Math.Round(cardW * dpiX));
                    int ph = Math.Max(24, (int)Math.Round(cardH * dpiY));
                    int sL = _useShadowGutter ? (int)Math.Round(ShadowMargin.Left * dpiX) : 0;
                    int sT = _useShadowGutter ? (int)Math.Round(ShadowMargin.Top * dpiY) : 0;
                    int sR = _useShadowGutter ? (int)Math.Round(ShadowMargin.Right * dpiX) : 0;
                    int sB = _useShadowGutter ? (int)Math.Round(ShadowMargin.Bottom * dpiY) : 0;

                    int effFrost = _style == "crystal" ? Math.Min(1, frostRadius) : frostRadius;
                    BitmapSource refracted = WallpaperRefractionSampler.RenderLiquidGlassFromScreen(
                        px, py, pw, ph, _cornerRadius * dpiX, effFrost, isPopupSurface, sL, sT, sR, sB, _style);
                    ApplyRefractedBitmap(refracted);
                }
                catch
                {
                    _hasLiveRefraction = false;
                    RefractionLayer.Background = null;
                    ApplyLiquidFallbackOrRefractedChrome();
                }
            }

            /// <summary>
            /// Binds desktop-layer surface to the real-time 144 FPS GPU HLSL LiquidGlassShaderEffect
            /// backed by SharedWallpaperTextureHub (falls back to async CPU only if GPU shader is unsupported).
            /// </summary>
            public void RefreshWallpaperRefraction(double leftDip, double topDip, double widthDip, double heightDip, bool enabled, Window ownerWindow = null, int frostRadius = 2, bool isPopupSurface = false)
            {
                _lastLeftDip = leftDip;
                _lastTopDip = topDip;
                _lastWidthDip = widthDip;
                _lastHeightDip = heightDip;
                AttachOwnerWindow(ownerWindow);

                double cardW = widthDip - ShadowMargin.Left - ShadowMargin.Right;
                double cardH = heightDip - ShadowMargin.Top - ShadowMargin.Bottom;
                int mySeq = Interlocked.Increment(ref _refractionSeq);
                if (!enabled || cardW < 24 || cardH < 20)
                {
                    _gpuEnabled = false;
                    _gpuActive = false;
                    _hasLiveRefraction = false;
                    RefractionLayer.Background = null;
                    ReleaseGpuSubscription();
                    ApplyLiquidFallbackOrRefractedChrome();
                    return;
                }

                if (_gpuEffect != null && LiquidGlassShaderEffect.IsSupported && !isPopupSurface)
                {
                    _gpuEnabled = true;
                    _gpuEffect.ApplySkin(_style, false);
                    EnsureGpuSubscription(ownerWindow);
                    if (SharedWallpaperTextureHub.HasTexture)
                    {
                        UpdateGpuRect(leftDip, topDip, widthDip, heightDip, ownerWindow);
                    }
                    else
                    {
                        _gpuActive = false;
                        _hasLiveRefraction = false;
                        ApplyLiquidFallbackOrRefractedChrome();
                    }
                    return;
                }

                // CPU fallback path if hardware shader is unavailable
                _gpuEnabled = false;
                _gpuActive = false;
                double dpiX = 1.0, dpiY = 1.0;
                ResolveDpi(ownerWindow, out dpiX, out dpiY);

                double cardLeft = leftDip + ShadowMargin.Left;
                double cardTop = topDip + ShadowMargin.Top;
                int px = (int)Math.Round(cardLeft * dpiX);
                int py = (int)Math.Round(cardTop * dpiY);
                int pw = Math.Max(24, (int)Math.Round(cardW * dpiX));
                int ph = Math.Max(24, (int)Math.Round(cardH * dpiY));
                int sL = _useShadowGutter ? (int)Math.Round(ShadowMargin.Left * dpiX) : 0;
                int sT = _useShadowGutter ? (int)Math.Round(ShadowMargin.Top * dpiY) : 0;
                int sR = _useShadowGutter ? (int)Math.Round(ShadowMargin.Right * dpiX) : 0;
                int sB = _useShadowGutter ? (int)Math.Round(ShadowMargin.Bottom * dpiY) : 0;
                double radPx = _cornerRadius * dpiX;
                string skin = _style;
                int effFrost = skin == "crystal" ? 1 : frostRadius;
                var disp = Root.Dispatcher;

                Task.Run(delegate
                {
                    if (mySeq != Thread.VolatileRead(ref _refractionSeq)) return;
                    BitmapSource refracted = null;
                    try
                    {
                        refracted = WallpaperRefractionSampler.RenderLiquidGlassFromDesktopWallpaper(
                            px, py, pw, ph, radPx, effFrost, isPopupSurface, sL, sT, sR, sB, skin);
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.RefreshWallpaperRefraction", diagEx); }

                    if (mySeq != Thread.VolatileRead(ref _refractionSeq)) return;
                    if (disp != null)
                    {
                        disp.BeginInvoke(new Action(delegate
                        {
                            if (mySeq != Thread.VolatileRead(ref _refractionSeq)) return;
                            ApplyRefractedBitmap(refracted);
                        }));
                    }
                });
            }

            private void ApplyRefractedBitmap(BitmapSource refracted)
            {
                if (refracted != null)
                {
                    var brush = new ImageBrush(refracted) { Stretch = Stretch.Fill };
                    brush.Freeze();
                    RefractionLayer.Background = brush;
                    _hasLiveRefraction = true;
                    ApplyLiquidFallbackOrRefractedChrome();
                }
                else
                {
                    _hasLiveRefraction = false;
                    RefractionLayer.Background = null;
                    ApplyLiquidFallbackOrRefractedChrome();
                }
            }

            private static void ResolveDpi(Window ownerWindow, out double dpiX, out double dpiY)
            {
                dpiX = 1.0;
                dpiY = 1.0;
                if (ownerWindow != null)
                {
                    try
                    {
                        var src = PresentationSource.FromVisual(ownerWindow);
                        if (src != null && src.CompositionTarget != null)
                        {
                            double mx = src.CompositionTarget.TransformToDevice.M11;
                            double my = src.CompositionTarget.TransformToDevice.M22;
                            if (mx >= 0.5 && mx <= 4.0) dpiX = mx;
                            if (my >= 0.5 && my <= 4.0) dpiY = my;
                            return;
                        }
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.ResolveDpi", diagEx); }
                }
                try
                {
                    var m = Win32Desktop.GetFastScreenMetrics();
                    if (m.DpiScaleX >= 0.5 && m.DpiScaleX <= 4.0) dpiX = m.DpiScaleX;
                    if (m.DpiScaleY >= 0.5 && m.DpiScaleY <= 4.0) dpiY = m.DpiScaleY;
                }
                catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.ResolveDpi", diagEx); }
            }

            private static BitmapSource TryCaptureLiveScreenExcludingSelf(
                Window ownerWindow,
                int px, int py, int pw, int ph,
                double cornerRadiusPx, int frostRadius, bool isPopupSurface,
                int sL, int sT, int sR, int sB)
            {
                IntPtr hwnd = IntPtr.Zero;
                try { hwnd = new WindowInteropHelper(ownerWindow).Handle; } catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.TryCaptureLiveScreenExcludingSelf", diagEx); }
                if (hwnd == IntPtr.Zero) return null;

                bool excluded = false;
                try
                {
                    excluded = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
                    if (!excluded) return null;
                    try { DwmFlush(); } catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.TryCaptureLiveScreenExcludingSelf", diagEx); }
                    return WallpaperRefractionSampler.RenderLiquidGlassFromScreen(
                        px, py, pw, ph, cornerRadiusPx, frostRadius, isPopupSurface, sL, sT, sR, sB);
                }
                catch
                {
                    return null;
                }
                finally
                {
                    if (excluded)
                    {
                        try { SetWindowDisplayAffinity(hwnd, WDA_NONE); } catch (Exception diagEx) { DiagLog.Swallow("LiquidGlassChrome.TryCaptureLiveScreenExcludingSelf", diagEx); }
                    }
                }
            }
        }
    }
}