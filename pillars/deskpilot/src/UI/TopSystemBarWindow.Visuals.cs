using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Effects;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;


namespace DeskPilot
{
    public partial class TopSystemBarWindow
    {
        public void RebuildVisual()
        {
            var cfg = _engine.Config.TopSystemBar ?? new TopSystemBarConfig();
            string style = DockBarWindow.NormalizeDockSkin(string.IsNullOrEmpty(cfg.Style) ? "liquid" : cfg.Style);
            string hoverEffect = string.IsNullOrEmpty(cfg.HoverEffect) ? "magnify" : cfg.HoverEffect;
            _isVertical = string.Equals(cfg.Orientation, "vertical", StringComparison.OrdinalIgnoreCase);
            _tiltDeg = Math.Max(-45.0, Math.Min(45.0, cfg.TiltAngleDeg));

            _baseSize = Math.Max(16, Math.Min(64, cfg.IconSize));
            _iconGap = Math.Max(2, Math.Min(36, cfg.IconSpacing));
            double hoverScale = Math.Max(1.0, Math.Min(1.80, cfg.HoverScale));
            double hoverRadius = Math.Max(1.0, Math.Min(4.5, cfg.HoverRadius));
            int hoverLift = Math.Max(0, Math.Min(26, cfg.HoverLiftPx));
            double barOpacity = Math.Max(0.30, Math.Min(1.0, cfg.BarOpacity > 0.05 ? cfg.BarOpacity : 1.0));
            double shadowOpacity = Math.Max(0.0, Math.Min(1.0, cfg.IconShadowOpacity));

            bool showRef = !_isVertical && cfg.ShowReflection && style == "reflection";
            double refRatio = Math.Max(0.15, Math.Min(1.00, cfg.ReflectionHeightRatio > 0.05 ? cfg.ReflectionHeightRatio : 0.55));
            double refOpacity = Math.Max(0.10, Math.Min(1.0, cfg.ReflectionOpacity > 0.05 ? cfg.ReflectionOpacity : 0.60));
            _refHeight = showRef ? (int)Math.Round(_baseSize * refRatio) : 0;
            _refGap = showRef ? Math.Max(-4, Math.Min(14, cfg.ReflectionGapPx)) : 0;

            _tooltipText.FontSize = Math.Max(10, Math.Min(16, cfg.TooltipFontSize));
            if (_tooltipArrowUp != null) _tooltipArrowUp.Visibility = (_isVertical || Math.Abs(_tiltDeg) > 1.0) ? Visibility.Collapsed : Visibility.Visible;
            _itemsCanvas.Opacity = barOpacity;
            _pillBackdrop.Opacity = barOpacity;

            _itemsCanvas.Children.Clear();
            _slots.Clear();
            _hoveredIndex = -1;
            _tooltipPositioned = false;
            _tooltipContainer.Visibility = Visibility.Collapsed;
            _recycleIconImg = null;
            _recycleShadowImg = null;
            _recycleRefImg = null;

            ContextMenu sharedMenu = BuildCapsuleMenu(cfg);
            _rootCanvas.ContextMenu = sharedMenu;

            var entries = GetNativeEntries();
            double restSpan = entries.Count * _baseSize + Math.Max(0, entries.Count - 1) * _iconGap;
            double extraWave = (hoverEffect == "magnify")
                ? _baseSize * (hoverScale - 1.0) * (hoverRadius * 1.35 + 1.2)
                : 0;

            var m = Win32Desktop.GetFastScreenMetrics();
            _dpiX = m.DpiScaleX > 0.1 ? m.DpiScaleX : 1.0;
            _dpiY = m.DpiScaleY > 0.1 ? m.DpiScaleY : 1.0;
            double workWidthDip = m.WorkW / _dpiX;
            double workHeightDip = m.WorkH / _dpiY;

            double maxIconScale = (hoverEffect == "magnify") ? hoverScale : ((hoverEffect == "bounce") ? 1.12 : 1.0);
            double absTilt = Math.Abs(_tiltDeg);
            _allocatedTiltDeg = (absTilt < 0.1) ? 0.0 : (absTilt <= 25.0 ? 25.0 : 45.0);
            double rad = _allocatedTiltDeg * Math.PI / 180.0;
            double sinA = Math.Sin(rad);
            double cosA = Math.Cos(rad);

            bool isPill = (DockBarWindow.NormalizeDockSkin(style) != "reflection");
            if (_isVertical)
            {
                double visualBarW = _baseSize + (isPill ? 14.0 : 4.0);
                double visualBarH = restSpan + (isPill ? 30.0 : 8.0);
                double maxSpan = restSpan + extraWave + 32;
                double rotW = visualBarW * cosA + maxSpan * sinA;
                double rotH = visualBarW * sinA + maxSpan * cosA;
                _winW = Math.Min(workWidthDip - 8, Math.Max(280, Math.Ceiling(rotW + _baseSize * maxIconScale + 180)));
                _winH = Math.Min(workHeightDip - 8, Math.Max(200, Math.Ceiling(rotH + 72)));
                _baselineX = _winW / 2.0;
                _baselineY = _winH / 2.0;
                _rotCenterX = _baselineX;
                _rotCenterY = _baselineY;
                _visualRestTop = Math.Max(0, (_winH - visualBarH) / 2.0);
            }
            else
            {
                double visualBarW = restSpan + (isPill ? 30.0 : 8.0);
                double maxUpwardJump = _baseSize * (maxIconScale - 1.0) + Math.Max(hoverEffect == "bounce" ? 8 : 0, hoverLift);
                double maxRefH = showRef ? (_refHeight * Math.Min(1.25, maxIconScale) + Math.Max(0, _refGap)) : 0;
                double tipHeadroom = cfg.ShowTooltip ? (Math.Max(10, Math.Min(16, cfg.TooltipFontSize)) + 28) : 22;
                double tiltExtraH = Math.Ceiling((visualBarW * 0.5) * sinA);
                double topHeadroom = Math.Ceiling(maxUpwardJump + 14 + tiltExtraH);

                double maxSpan = restSpan + extraWave + 72;
                _winW = Math.Min(workWidthDip - 12, Math.Max(220, Math.Ceiling(maxSpan)));
                _baselineX = _winW / 2.0;
                _baselineY = topHeadroom + _baseSize;
                _rotCenterX = _baselineX;
                _rotCenterY = _baselineY - _baseSize / 2.0;
                _visualRestTop = isPill ? (_baselineY - _baseSize - 6) : (_baselineY - _baseSize);
                _winH = Math.Min(workHeightDip - 8, Math.Ceiling(_baselineY + maxRefH + tipHeadroom + tiltExtraH + 18));
            }

            Width = _winW;
            Height = _winH;
            _rootCanvas.Width = _winW;
            _rootCanvas.Height = _winH;
            _barVisualHost.Width = _winW;
            _barVisualHost.Height = _winH;
            _itemsCanvas.Width = _winW;
            _itemsCanvas.Height = _winH;
            _barRotateTransform.CenterX = _rotCenterX;
            _barRotateTransform.CenterY = _rotCenterY;
            _barRotateTransform.Angle = _tiltDeg;
            _lastLiveTotalSpan = -1;
            _restPillW = 0;
            _restPillH = 0;
            _livePillW = 0;
            _livePillH = 0;
            _pillShadowSuppressed = false;
            _pillScale.ScaleX = 1.0;
            _pillScale.ScaleY = 1.0;
            _pillTranslate.X = 0.0;
            _pillTranslate.Y = 0.0;
            _tooltipPositioned = false;

            double gpuRefCacheScale = Math.Max(1.25, Math.Min(2.4, Math.Min(1.35, hoverScale) * _dpiX));

            double restCursorX = (_winW - restSpan) / 2.0;
            double restCursorY = (_winH - restSpan) / 2.0;
            for (int i = 0; i < entries.Count; i++)
            {
                var entry = entries[i];
                double centerX = _isVertical ? _baselineX : (restCursorX + _baseSize / 2.0);
                double centerY = _isVertical ? (restCursorY + _baseSize / 2.0) : (_baselineY - _baseSize / 2.0);
                double restLeft = Math.Round(centerX - _baseSize / 2.0);
                double restTop = Math.Round(_isVertical ? (centerY - _baseSize / 2.0) : (_baselineY - _baseSize));

                // Mirror reflection placed FIRST (lower z-order), GPU-cached once!
                Canvas refBox = null;
                ScaleTransform refScale = null;
                TranslateTransform refTranslate = null;
                Image refImg = null;
                if (showRef)
                {
                    refImg = new Image
                    {
                        Width = _baseSize,
                        Height = _baseSize,
                        Stretch = Stretch.Uniform,
                        RenderTransformOrigin = new Point(0.5, 0.5),
                        RenderTransform = new ScaleTransform(1, -1)
                    };
                    RenderOptions.SetBitmapScalingMode(refImg, BitmapScalingMode.Fant);

                    double blurRadius = Math.Max(0.0, Math.Min(8.0, cfg.ReflectionBlur));
                    if (blurRadius > 0.1)
                    {
                        refImg.Effect = new BlurEffect { Radius = blurRadius, KernelType = KernelType.Gaussian };
                    }

                    refScale = new ScaleTransform(1.0, 1.0);
                    refTranslate = new TranslateTransform(0.0, 0.0);
                    var refTransformGroup = new TransformGroup();
                    refTransformGroup.Children.Add(refScale);
                    refTransformGroup.Children.Add(refTranslate);

                    refBox = new Canvas
                    {
                        Width = _baseSize,
                        Height = _refHeight,
                        ClipToBounds = true,
                        IsHitTestVisible = false,
                        RenderTransformOrigin = new Point(0.5, 0.0),
                        RenderTransform = refTransformGroup,
                        CacheMode = new System.Windows.Media.BitmapCache { RenderAtScale = gpuRefCacheScale, SnapsToDevicePixels = false }
                    };
                    Canvas.SetLeft(refImg, 0);
                    Canvas.SetTop(refImg, 0);

                    byte a0 = (byte)Math.Round(228 * refOpacity);
                    byte a1 = (byte)Math.Round(155 * refOpacity);
                    byte a2 = (byte)Math.Round(72 * refOpacity);
                    byte a3 = (byte)Math.Round(18 * refOpacity);
                    var refMask = new LinearGradientBrush
                    {
                        MappingMode = BrushMappingMode.Absolute,
                        StartPoint = new Point(0, 0),
                        EndPoint = new Point(0, Math.Max(4, _refHeight))
                    };
                    refMask.GradientStops.Add(new GradientStop(Color.FromArgb(a0, 255, 255, 255), 0.0));
                    refMask.GradientStops.Add(new GradientStop(Color.FromArgb(a1, 255, 255, 255), 0.42));
                    refMask.GradientStops.Add(new GradientStop(Color.FromArgb(a2, 255, 255, 255), 0.72));
                    refMask.GradientStops.Add(new GradientStop(Color.FromArgb(a3, 255, 255, 255), 0.88));
                    refMask.GradientStops.Add(new GradientStop(Color.FromArgb(0, 255, 255, 255), 0.97));
                    refMask.GradientStops.Add(new GradientStop(Color.FromArgb(0, 255, 255, 255), 1.0));
                    refMask.Freeze();
                    refBox.OpacityMask = refMask;

                    refBox.Children.Add(refImg);
                    Canvas.SetLeft(refBox, restLeft);
                    Canvas.SetTop(refBox, Math.Round(_baselineY + _refGap));
                    Panel.SetZIndex(refBox, 20);
                    _itemsCanvas.Children.Add(refBox);
                    if (entry.IsRecycleBin) _recycleRefImg = refImg;
                }

                // Pure 256x256 HD icon host: DropShadowEffect lives on a sibling behind-layer so WPF NEVER
                // rasterizes the foreground icon down to a blurry 1x logical-pixel Effect buffer!
                var mainScale = new ScaleTransform(1.0, 1.0);
                var mainTranslate = new TranslateTransform(0.0, 0.0);
                var mainTransformGroup = new TransformGroup();
                mainTransformGroup.Children.Add(mainScale);
                mainTransformGroup.Children.Add(mainTranslate);

                DropShadowEffect iconShadow = null;
                Image shadowImg = null;
                if (shadowOpacity > 0.05 || hoverEffect == "glow")
                {
                    iconShadow = new DropShadowEffect
                    {
                        Color = Colors.Black,
                        BlurRadius = 6,
                        ShadowDepth = 2,
                        Opacity = shadowOpacity * 0.75
                    };
                    shadowImg = new Image
                    {
                        Width = _baseSize,
                        Height = _baseSize,
                        Stretch = Stretch.Uniform,
                        IsHitTestVisible = false,
                        Effect = iconShadow
                    };
                    RenderOptions.SetBitmapScalingMode(shadowImg, BitmapScalingMode.Fant);
                    if (entry.IsRecycleBin) _recycleShadowImg = shadowImg;
                }

                var img = new Image
                {
                    Width = _baseSize,
                    Height = _baseSize,
                    Stretch = Stretch.Uniform
                };
                RenderOptions.SetBitmapScalingMode(img, BitmapScalingMode.Fant);
                if (entry.IsRecycleBin) _recycleIconImg = img;
                LoadEntryIconAsync(entry, img, shadowImg, refImg);

                var iconStack = new Grid { Width = _baseSize, Height = _baseSize };
                if (shadowImg != null) iconStack.Children.Add(shadowImg);
                iconStack.Children.Add(img);

                var mainHost = new Border
                {
                    Width = _baseSize,
                    Height = _baseSize,
                    CornerRadius = new CornerRadius(Math.Max(6, _baseSize * 0.25)),
                    Background = Brushes.Transparent,
                    BorderBrush = Brushes.Transparent,
                    BorderThickness = new Thickness(0),
                    Cursor = Cursors.Hand,
                    AllowDrop = entry.IsRecycleBin,
                    UseLayoutRounding = true,
                    SnapsToDevicePixels = true,
                    RenderTransformOrigin = _isVertical ? new Point(0.5, 0.5) : new Point(0.5, 1.0),
                    RenderTransform = mainTransformGroup,
                    ContextMenu = sharedMenu,
                    Child = iconStack
                };
                Canvas.SetLeft(mainHost, restLeft);
                Canvas.SetTop(mainHost, restTop);
                Panel.SetZIndex(mainHost, 200);

                mainHost.MouseLeftButtonUp += delegate(object s, MouseButtonEventArgs ev)
                {
                    ev.Handled = true;
                    LaunchEntry(entry);
                };

                if (entry.IsRecycleBin)
                {
                    DragEventHandler onRecycleDrag = delegate(object s, DragEventArgs e)
                    {
                        if (e.Data.GetDataPresent(DataFormats.FileDrop))
                        {
                            e.Effects = DragDropEffects.Move;
                            mainHost.Background = UiTheme.BrushHex("#EF4444", 125);
                        }
                        else e.Effects = DragDropEffects.None;
                        e.Handled = true;
                    };
                    mainHost.DragEnter += onRecycleDrag;
                    mainHost.DragOver += onRecycleDrag;
                    mainHost.DragLeave += delegate
                    {
                        mainHost.Background = Brushes.Transparent;
                    };
                    mainHost.Drop += async delegate(object s, DragEventArgs e)
                    {
                        e.Handled = true;
                        mainHost.Background = Brushes.Transparent;
                        try
                        {
                            if (!e.Data.GetDataPresent(DataFormats.FileDrop)) return;
                            var files = e.Data.GetData(DataFormats.FileDrop) as string[];
                            if (files == null || files.Length == 0) return;
                            await Win32Desktop.MoveToRecycleBinAsync(files);
                            RefreshRecycleIcon();
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("TopSystemBarWindow.RebuildVisual", diagEx); }
                    };
                }

                _itemsCanvas.Children.Add(mainHost);

                _slots.Add(new TopSlot
                {
                    Entry = entry,
                    MainHost = mainHost,
                    MainScale = mainScale,
                    MainTranslate = mainTranslate,
                    IconShadow = iconShadow,
                    RefHost = refBox,
                    RefScale = refScale,
                    RefTranslate = refTranslate,
                    RestCenterX = centerX,
                    LiveCenterX = centerX,
                    RestLeft = restLeft,
                    RestCenterY = centerY,
                    LiveCenterY = centerY,
                    RestTop = restTop,
                    LastMainZ = 200,
                    LastRefZ = 20
                });
                if (_isVertical) restCursorY += _baseSize + _iconGap;
                else restCursorX += _baseSize + _iconGap;
            }

            // Style optical glass capsule (liquid / aurora / obsidian / crystal) or native reflection
            if (isPill)
            {
                _pillBackdrop.Visibility = Visibility.Visible;
                var lg = style == "obsidian"
                    ? new LinearGradientBrush(Color.FromArgb(172, 16, 18, 26), Color.FromArgb(196, 8, 10, 16), 90)
                    : (style == "aurora"
                        ? new LinearGradientBrush(Color.FromArgb(46, 125, 211, 252), Color.FromArgb(48, 139, 92, 246), 45)
                        : new LinearGradientBrush(Color.FromArgb(44, 255, 255, 255), Color.FromArgb(40, 12, 16, 26), 90));
                lg.Freeze();
                _pillBackdrop.Background = lg;
                _pillBackdrop.BorderBrush = LiquidGlassChrome.BuildCrystalRimBrush(style == "obsidian" ? 0.78 : 1.0);
                _pillBackdrop.BorderThickness = new Thickness(1.2);
                int radius = Math.Max(18, Math.Min(32, cfg.BackdropRadius));
                _pillBackdrop.CornerRadius = new CornerRadius(radius);
                if (_innerRim != null) _innerRim.Visibility = Visibility.Collapsed;
                var sh = new DropShadowEffect { Color = Colors.Black, BlurRadius = 22, ShadowDepth = 5, Direction = 270, Opacity = style == "obsidian" ? 0.44 : 0.34 };
                sh.Freeze();
                _pillRestShadow = sh;
                _pillBackdrop.Effect = sh;
            }
            else
            {
                _pillBackdrop.Visibility = Visibility.Collapsed;
                _pillRestShadow = null;
                _pillBackdrop.Effect = null;
                _pillGlassRect.Visibility = Visibility.Collapsed;
                _pillGpuEnabled = false;
            }

            _lastTopBarSig = ComputeTopBarSig(cfg);
            LayoutSlotsFrame();
            ApplyPosition();
            ApplyLayerMode();
            RefreshLiquidGlassBackdrop();
        }

        private string _lastTopBarSig;
        private int _liquidRefreshSeq;

        private static string ComputeTopBarSig(TopSystemBarConfig cfg)
        {
            if (cfg == null) return "";
            return string.Format("{0}|{1}|{2}|{3}|{4}|{5}|{6}|{7}|{8}|{9}|{10}|{11}",
                cfg.Style, cfg.Orientation, cfg.TiltAngleDeg, cfg.LayerMode, cfg.HoverEffect,
                cfg.IconSize, cfg.IconSpacing, cfg.TopMarginPx, cfg.HorizontalOffsetPx,
                cfg.BarOpacity, cfg.BackdropRadius, cfg.ShowReflection);
        }

        public void RebuildVisualIfChanged()
        {
            var cfg = _engine != null && _engine.Config != null ? _engine.Config.TopSystemBar : null;
            string sig = ComputeTopBarSig(cfg);
            if (string.Equals(sig, _lastTopBarSig, StringComparison.Ordinal))
                return;
            RebuildVisual();
        }

        public void RefreshLiquidGlassBackdrop()
        {
            var cfg = _engine != null && _engine.Config != null ? _engine.Config.TopSystemBar : null;
            if (cfg == null) return;
            string style = DockBarWindow.NormalizeDockSkin(string.IsNullOrEmpty(cfg.Style) ? "liquid" : cfg.Style);
            bool enableRefract = _engine.Config.Widgets == null || _engine.Config.Widgets.EnableWallpaperRefraction;
            if (style == "reflection" || _pillBackdrop == null || _pillBackdrop.Visibility != Visibility.Visible || !enableRefract)
            {
                _pillGpuEnabled = false;
                if (_pillGlassRect != null) _pillGlassRect.Visibility = Visibility.Collapsed;
                ReleaseTopBarGpuSubscription();
                return;
            }

            if (_pillShader != null && LiquidGlassShaderEffect.IsSupported)
            {
                _pillGpuEnabled = true;
                _pillShader.ApplySkin(style, false);
                EnsureTopBarGpuSubscription();
                UpdatePillGpuShaderRect();
                return;
            }

            double pillW = _livePillW > 0 ? _livePillW : _pillBackdrop.Width;
            double pillH = _livePillH > 0 ? _livePillH : _pillBackdrop.Height;
            double pillL = _livePillW > 0 ? _livePillLeft : Canvas.GetLeft(_pillBackdrop);
            double pillT = _livePillH > 0 ? _livePillTop : Canvas.GetTop(_pillBackdrop);
            if (double.IsNaN(pillW) || double.IsNaN(pillH) || double.IsNaN(pillL) || double.IsNaN(pillT) || pillW < 24 || pillH < 20)
                return;

            int mySeq = System.Threading.Interlocked.Increment(ref _liquidRefreshSeq);
            int px = (int)Math.Round((Left + pillL) * _dpiX);
            int py = (int)Math.Round((Top + pillT) * _dpiY);
            int pw = Math.Max(32, (int)Math.Round(pillW * _dpiX));
            int ph = Math.Max(22, (int)Math.Round(pillH * _dpiY));
            double radPx = Math.Min(Math.Min(pw, ph) * 0.495, Math.Max(18.0, cfg.BackdropRadius) * _dpiX);
            int frost = style == "crystal" ? 1 : 2;
            var disp = Dispatcher;

            System.Threading.Tasks.Task.Run(delegate
            {
                if (mySeq != System.Threading.Thread.VolatileRead(ref _liquidRefreshSeq)) return;
                BitmapSource refracted = null;
                try
                {
                    refracted = WallpaperRefractionSampler.RenderLiquidGlassFromDesktopWallpaper(
                        px, py, pw, ph, radPx, frost, false, 0, 0, 0, 0, style);
                }
                catch (Exception diagEx) { DiagLog.Swallow("TopSystemBarWindow.RefreshLiquidGlassBackdrop", diagEx); }
                if (refracted == null || mySeq != System.Threading.Thread.VolatileRead(ref _liquidRefreshSeq)) return;
                disp.BeginInvoke(new Action(delegate
                {
                    if (mySeq != System.Threading.Thread.VolatileRead(ref _liquidRefreshSeq)) return;
                    var brush = new ImageBrush(refracted) { Stretch = Stretch.Fill };
                    brush.Freeze();
                    _pillBackdrop.Background = brush;
                    _pillBackdrop.BorderBrush = Brushes.Transparent;
                    _pillBackdrop.BorderThickness = new Thickness(0);
                    _pillBackdrop.CornerRadius = new CornerRadius(0);
                }));
            });
        }

        private void EnsureTopBarGpuSubscription()
        {
            if (_pillGpuSubscribed) return;
            _pillGpuSubscribed = true;
            SharedWallpaperTextureHub.RegisterConsumer(Dispatcher);
            SharedWallpaperTextureHub.TextureUpdated += OnTopBarSharedTextureUpdated;
        }

        private void ReleaseTopBarGpuSubscription()
        {
            if (!_pillGpuSubscribed) return;
            _pillGpuSubscribed = false;
            SharedWallpaperTextureHub.TextureUpdated -= OnTopBarSharedTextureUpdated;
            SharedWallpaperTextureHub.UnregisterConsumer();
        }

        private void OnTopBarSharedTextureUpdated()
        {
            if (_isClosed || !_pillGpuEnabled) return;
            if (Dispatcher.CheckAccess()) UpdatePillGpuShaderRect();
            else Dispatcher.BeginInvoke(new Action(UpdatePillGpuShaderRect));
        }

        private void UpdatePillGpuShaderRect()
        {
            if (_isClosed || !_pillGpuEnabled || _pillShader == null || _pillBackdrop == null || _pillBackdrop.Visibility != Visibility.Visible)
                return;
            if (!SharedWallpaperTextureHub.HasTexture) return;

            double pillW = _livePillW > 0 ? _livePillW : _pillBackdrop.Width;
            double pillH = _livePillH > 0 ? _livePillH : _pillBackdrop.Height;
            double pillL = _livePillW > 0 ? _livePillLeft : Canvas.GetLeft(_pillBackdrop);
            double pillT = _livePillH > 0 ? _livePillTop : Canvas.GetTop(_pillBackdrop);
            if (double.IsNaN(pillW) || double.IsNaN(pillH) || double.IsNaN(pillL) || double.IsNaN(pillT) || pillW < 24 || pillH < 20)
                return;

            int ox, oy, covW, covH, pxW, pxH;
            SharedWallpaperTextureHub.GetTextureGeometry(out ox, out oy, out covW, out covH, out pxW, out pxH);
            if (covW < 64 || covH < 64) return;

            var cfg = _engine != null && _engine.Config != null ? _engine.Config.TopSystemBar : null;
            double radiusDip = cfg != null ? Math.Max(18.0, Math.Min(32.0, cfg.BackdropRadius)) : 22.0;
            double px = (Left + pillL) * _dpiX;
            double py = (Top + pillT) * _dpiY;
            double pw = Math.Max(32.0, pillW * _dpiX);
            double ph = Math.Max(20.0, pillH * _dpiY);

            _pillShader.UpdateRectPx(
                SharedWallpaperTextureHub.SharedBitmap,
                SharedWallpaperTextureHub.SharedBlurBitmap,
                px, py, pw, ph, radiusDip * _dpiX, ox, oy, covW, covH, pxW, pxH);
            double rectW = _restPillW > 0 ? _restPillW : pillW;
            double rectH = _restPillH > 0 ? _restPillH : pillH;
            if (Math.Abs(_pillGlassRect.Width - rectW) > 0.25) _pillGlassRect.Width = rectW;
            if (Math.Abs(_pillGlassRect.Height - rectH) > 0.25) _pillGlassRect.Height = rectH;
            if (_pillGlassRect.Visibility != Visibility.Visible)
            {
                _pillBackdrop.Background = Brushes.Transparent;
                _pillBackdrop.BorderBrush = Brushes.Transparent;
                _pillBackdrop.BorderThickness = new Thickness(0);
                _pillBackdrop.CornerRadius = new CornerRadius(0);
                _pillGlassRect.Visibility = Visibility.Visible;
            }
        }

        internal static Action<string, double> ExternalLiveSyncHandler;

        public static void RepositionActiveInstance()
        {
            var inst = _activeInstance;
            if (inst == null) { Action<string, double> ext = ExternalLiveSyncHandler; if (ext != null) ext("reposition", 0.0); return; }
            try
            {
                if (inst.Dispatcher.CheckAccess()) inst.ApplyPosition();
                else inst.Dispatcher.BeginInvoke(new Action(inst.ApplyPosition));
            }
            catch (Exception diagEx) { DiagLog.Swallow("TopSystemBarWindow.RepositionActiveInstance", diagEx); }
        }

        public static void RefreshActiveInstance()
        {
            var inst = _activeInstance;
            if (inst == null) { Action<string, double> ext = ExternalLiveSyncHandler; if (ext != null) ext("refresh", 0.0); return; }
            try
            {
                if (inst.Dispatcher.CheckAccess()) inst.RebuildVisual();
                else inst.Dispatcher.BeginInvoke(new Action(inst.RebuildVisual));
            }
            catch (Exception diagEx) { DiagLog.Swallow("TopSystemBarWindow.RefreshActiveInstance", diagEx); }
        }

        public static void UpdateTiltActiveInstance(double tiltDeg)
        {
            var inst = _activeInstance;
            if (inst == null) { Action<string, double> ext = ExternalLiveSyncHandler; if (ext != null) ext("tilt", tiltDeg); return; }
            try
            {
                if (inst.Dispatcher.CheckAccess()) inst.ApplyTiltLive(tiltDeg);
                else inst.Dispatcher.BeginInvoke(new Action(delegate { inst.ApplyTiltLive(tiltDeg); }));
            }
            catch (Exception diagEx) { DiagLog.Swallow("TopSystemBarWindow.UpdateTiltActiveInstance", diagEx); }
        }

        public void ApplyTiltLive(double tiltDeg)
        {
            double clamped = Math.Max(-45.0, Math.Min(45.0, tiltDeg));
            if (Math.Abs(clamped) > _allocatedTiltDeg + 0.05)
            {
                RebuildVisual();
                return;
            }
            _tiltDeg = clamped;
            _barRotateTransform.Angle = clamped;
            if (_tooltipArrowUp != null)
            {
                _tooltipArrowUp.Visibility = (_isVertical || Math.Abs(_tiltDeg) > 1.0) ? Visibility.Collapsed : Visibility.Visible;
            }
            _tooltipPositioned = false;
        }

        internal static void ComputePlacement(
            TopSystemBarConfig cfg,
            DynamicIslandConfig islandCfg,
            double workLeftDip,
            double workTopDip,
            double workWidthDip,
            double workHeightDip,
            int itemCount,
            out bool isPill,
            out bool showRef,
            out double visualBarW,
            out double visualBarH,
            out double maxOffsetX,
            out double offsetX,
            out double maxTopMargin,
            out double topMargin,
            out double iconCenterX,
            out double iconCenterY)
        {
            var c = cfg ?? new TopSystemBarConfig();
            string style = DockBarWindow.NormalizeDockSkin(string.IsNullOrEmpty(c.Style) ? "liquid" : c.Style);
            bool vertical = string.Equals(c.Orientation, "vertical", StringComparison.OrdinalIgnoreCase);
            int baseSize = Math.Max(16, Math.Min(64, c.IconSize));
            int iconGap = Math.Max(2, Math.Min(36, c.IconSpacing));
            isPill = (style != "reflection");
            showRef = !vertical && c.ShowReflection && style == "reflection";
            double refRatio = Math.Max(0.15, Math.Min(1.00, c.ReflectionHeightRatio > 0.05 ? c.ReflectionHeightRatio : 0.55));
            int refHeight = showRef ? (int)Math.Round(baseSize * refRatio) : 0;
            int refGap = showRef ? Math.Max(-4, Math.Min(14, c.ReflectionGapPx)) : 0;

            int count = itemCount > 0 ? itemCount : 5;
            double restSpan = count * baseSize + Math.Max(0, count - 1) * iconGap;
            visualBarW = vertical
                ? (baseSize + (isPill ? 14.0 : 4.0))
                : (restSpan + (isPill ? 30.0 : 8.0));
            visualBarH = vertical
                ? (restSpan + (isPill ? 30.0 : 8.0))
                : (baseSize + (isPill ? 14.0 : 0.0) + (refHeight > 0 ? (refHeight + Math.Max(0, refGap)) : 0.0));

            maxOffsetX = Math.Max(0.0, (workWidthDip - visualBarW) / 2.0);
            offsetX = Math.Max(-maxOffsetX, Math.Min(maxOffsetX, c.HorizontalOffsetPx));
            maxTopMargin = Math.Max(0.0, workHeightDip - visualBarH);
            topMargin = Math.Max(0.0, Math.Min(maxTopMargin, c.TopMarginPx));

            // Smart collision avoidance with Top Dynamic Island when both are enabled
            if (islandCfg != null && islandCfg.Enabled)
            {
                double islW = islandCfg.Expanded ? Math.Min(1044.0, Math.Max(780.0, workWidthDip - 64.0)) : 328.0;
                double islH = islandCfg.Expanded ? 196.0 : 38.0;
                double islLeft = workLeftDip + (workWidthDip - islW) * 0.5 + islandCfg.HorizontalOffsetPx;
                double islTop = workTopDip + Math.Max(0.0, islandCfg.TopMarginPx);
                double barLeft = workLeftDip + (workWidthDip - visualBarW) * 0.5 + offsetX;
                double barTop = workTopDip + topMargin;

                bool overlapX = barLeft < (islLeft + islW + 10.0) && (barLeft + visualBarW) > (islLeft - 10.0);
                bool overlapY = barTop < (islTop + islH + 10.0) && (barTop + visualBarH) > (islTop - 10.0);
                if (overlapX && overlapY)
                {
                    double shiftedTop = (islTop - workTopDip) + islH + 12.0;
                    if (shiftedTop + visualBarH <= workHeightDip)
                        topMargin = shiftedTop;
                }
            }

            iconCenterX = workLeftDip + workWidthDip * 0.5 + offsetX;
            double iconOffsetFromTopDip = vertical
                ? (visualBarH * 0.5)
                : ((isPill ? 6.0 : 0.0) + baseSize * 0.5);
            iconCenterY = workTopDip + topMargin + iconOffsetFromTopDip;
        }

        private void VerifyAndFixPositionIfDrifted()
        {
            if (_isClosed || !_hasExpectedPx) return;
            IntPtr hwnd = new WindowInteropHelper(this).Handle;
            if (hwnd == IntPtr.Zero || !IsWindowVisible(hwnd)) return;
            RECT r;
            if (GetWindowRect(hwnd, out r))
            {
                if (Math.Abs(r.Left - _expectedPxX) > 2 || Math.Abs(r.Top - _expectedPxY) > 2)
                {
                    ApplyPosition();
                }
            }
        }

        public void ApplyPosition()
        {
            var cfg = _engine.Config.TopSystemBar ?? new TopSystemBarConfig();
            var islandCfg = (_engine != null && _engine.Config != null) ? _engine.Config.DynamicIsland : null;
            var m = Win32Desktop.GetFastScreenMetrics();
            _dpiX = m.DpiScaleX > 0.1 ? m.DpiScaleX : 1.0;
            _dpiY = m.DpiScaleY > 0.1 ? m.DpiScaleY : 1.0;
            double workLeftDip = m.WorkLeft / _dpiX;
            double workTopDip = m.WorkTop / _dpiY;
            double workWidthDip = m.WorkW / _dpiX;
            double workHeightDip = m.WorkH / _dpiY;

            bool isPill, showRef;
            double visualBarW, visualBarH, maxOffsetX, offsetX, maxTopMargin, topMargin, iconCenterX, iconCenterY;
            ComputePlacement(
                cfg, islandCfg,
                workLeftDip, workTopDip, workWidthDip, workHeightDip,
                _slots.Count > 0 ? _slots.Count : 5,
                out isPill, out showRef, out visualBarW, out visualBarH,
                out maxOffsetX, out offsetX, out maxTopMargin, out topMargin,
                out iconCenterX, out iconCenterY);

            double targetLeft = Math.Round(workLeftDip + (workWidthDip - _winW) / 2.0 + offsetX);
            double targetTop = Math.Round(workTopDip + topMargin - _visualRestTop);
            _expectedPxX = (int)Math.Round(targetLeft * _dpiX);
            _expectedPxY = (int)Math.Round(targetTop * _dpiY);
            _hasExpectedPx = true;

            Win32Desktop.SetOverlayBoundsDipAtomic(this, targetLeft, targetTop, _winW, _winH);
            RefreshLiquidGlassBackdrop();
        }

        private void LayoutSlotsFrame()
        {
            double totalLiveSpan = 0;
            for (int i = 0; i < _slots.Count; i++)
            {
                if (i > 0) totalLiveSpan += _iconGap;
                totalLiveSpan += _baseSize * _slots[i].CurrentScale;
            }

            if (_isVertical)
            {
                double curY = (_winH - totalLiveSpan) / 2.0;
                for (int i = 0; i < _slots.Count; i++)
                {
                    var sl = _slots[i];
                    double scaledH = _baseSize * sl.CurrentScale;
                    sl.LiveCenterY = curY + scaledH / 2.0;
                    sl.LiveCenterX = _baselineX;

                    bool atRest = Math.Abs(sl.CurrentScale - 1.0) < 0.004 && Math.Abs(sl.CurrentLift) < 0.05;
                    double targetTop = sl.LiveCenterY - _baseSize / 2.0;
                    double dy = atRest ? (Math.Round(targetTop) - sl.RestTop) : (targetTop - sl.RestTop);

                    sl.MainTranslate.X = 0.0;
                    sl.MainTranslate.Y = dy;
                    sl.MainScale.ScaleX = sl.CurrentScale;
                    sl.MainScale.ScaleY = sl.CurrentScale;
                    int mainZ = 100 + (int)Math.Round(sl.CurrentScale * 100);
                    if (sl.LastMainZ != mainZ)
                    {
                        sl.LastMainZ = mainZ;
                        Panel.SetZIndex(sl.MainHost, mainZ);
                    }
                    curY += scaledH + _iconGap;
                }

                if (Math.Abs(totalLiveSpan - _lastLiveTotalSpan) > 0.35)
                {
                    _lastLiveTotalSpan = totalLiveSpan;
                    double pillPadX = 6.0;
                    double pillPadY = 14.0;
                    double pillW = _baseSize + pillPadX * 2;
                    double pillH = totalLiveSpan + pillPadY * 2;
                    double pillLeft = _baselineX - pillW / 2.0;
                    double pillTop = (_winH - pillH) / 2.0;
                    ApplyPillBoundsGpu(pillLeft, pillTop, pillW, pillH);
                }
                return;
            }

            double curX = (_winW - totalLiveSpan) / 2.0;
            for (int i = 0; i < _slots.Count; i++)
            {
                var sl = _slots[i];
                double scaledW = _baseSize * sl.CurrentScale;
                sl.LiveCenterX = curX + scaledW / 2.0;
                sl.LiveCenterY = _baselineY - _baseSize / 2.0;

                bool atRest = Math.Abs(sl.CurrentScale - 1.0) < 0.004 && Math.Abs(sl.CurrentLift) < 0.05;
                double targetLeft = sl.LiveCenterX - _baseSize / 2.0;
                double dx = atRest ? (Math.Round(targetLeft) - sl.RestLeft) : (targetLeft - sl.RestLeft);

                sl.MainTranslate.X = dx;
                sl.MainTranslate.Y = atRest ? 0.0 : -sl.CurrentLift;
                sl.MainScale.ScaleX = sl.CurrentScale;
                sl.MainScale.ScaleY = sl.CurrentScale;
                int mainZ = 100 + (int)Math.Round(sl.CurrentScale * 100);
                if (sl.LastMainZ != mainZ)
                {
                    sl.LastMainZ = mainZ;
                    Panel.SetZIndex(sl.MainHost, mainZ);
                }

                if (sl.RefHost != null && sl.RefScale != null)
                {
                    double refYScale = Math.Min(1.22, sl.CurrentScale);
                    sl.RefTranslate.X = dx;
                    sl.RefTranslate.Y = atRest ? 0.0 : (sl.CurrentLift * 0.18);
                    sl.RefScale.ScaleX = sl.CurrentScale;
                    sl.RefScale.ScaleY = refYScale;
                    double targetRefOp = Math.Max(0.45, 1.0 - sl.CurrentLift / 48.0);
                    if (Math.Abs(sl.RefHost.Opacity - targetRefOp) > 0.005)
                        sl.RefHost.Opacity = targetRefOp;
                    int refZ = 10 + (int)Math.Round(sl.CurrentScale * 10);
                    if (sl.LastRefZ != refZ)
                    {
                        sl.LastRefZ = refZ;
                        Panel.SetZIndex(sl.RefHost, refZ);
                    }
                }

                curX += scaledW + _iconGap;
            }

            if (Math.Abs(totalLiveSpan - _lastLiveTotalSpan) > 0.35)
            {
                _lastLiveTotalSpan = totalLiveSpan;
                double pillPadX = 14.0;
                double pillPadY = 6.0;
                double pillW = totalLiveSpan + pillPadX * 2;
                double pillH = _baseSize + pillPadY * 2 + (_refHeight > 0 ? (_refHeight + Math.Max(0, _refGap)) : 0);
                double pillLeft = (_winW - pillW) / 2.0;
                double pillTop = _baselineY - _baseSize - pillPadY;
                ApplyPillBoundsGpu(pillLeft, pillTop, pillW, pillH);
            }
        }

        private void ApplyPillBoundsGpu(double pillLeft, double pillTop, double pillW, double pillH)
        {
            _livePillLeft = pillLeft;
            _livePillTop = pillTop;
            _livePillW = pillW;
            _livePillH = pillH;

            if (_restPillW <= 0 || _restPillH <= 0)
            {
                _restPillLeft = pillLeft;
                _restPillTop = pillTop;
                _restPillW = pillW;
                _restPillH = pillH;

                _hitStrip.Width = pillW;
                _hitStrip.Height = pillH;
                Canvas.SetLeft(_hitStrip, pillLeft);
                Canvas.SetTop(_hitStrip, pillTop);

                if (_pillBackdrop.Visibility == Visibility.Visible)
                {
                    _pillBackdrop.Width = pillW;
                    _pillBackdrop.Height = pillH;
                    Canvas.SetLeft(_pillBackdrop, pillLeft);
                    Canvas.SetTop(_pillBackdrop, pillTop);
                }

                _pillScale.ScaleX = 1.0;
                _pillScale.ScaleY = 1.0;
                _pillTranslate.X = 0.0;
                _pillTranslate.Y = 0.0;
            }
            else
            {
                _pillScale.ScaleX = pillW / _restPillW;
                _pillScale.ScaleY = pillH / _restPillH;
                _pillTranslate.X = (pillLeft + pillW * 0.5) - (_restPillLeft + _restPillW * 0.5);
                _pillTranslate.Y = (pillTop + pillH * 0.5) - (_restPillTop + _restPillH * 0.5);
            }

            if (_pillBackdrop.Visibility == Visibility.Visible)
            {
                UpdatePillGpuShaderRect();
            }
        }
    }
}