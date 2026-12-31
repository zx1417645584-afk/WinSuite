using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Effects;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;
using System.Windows.Threading;

namespace DeskPilot
{
    public partial class DockBarWindow : Window
    {
        public static string NormalizeDockSkin(string style)
        {
            if (string.IsNullOrEmpty(style)) return "liquid";
            string s = style.Trim().ToLowerInvariant();
            if (s == "reflection") return "reflection";
            if (s == "obsidian" || s == "matte") return "obsidian";
            if (s == "aurora") return "aurora";
            if (s == "crystal" || s == "minimal") return "crystal";
            return "liquid";
        }

        private static string ComputeDockConfigSig(DockBarConfig cfg)
        {
            if (cfg == null) return "";
            int itemCount = cfg.Items != null ? cfg.Items.Count : 0;
            return string.Format("{0}|{1}|{2}|{3}|{4}|{5}|{6}|{7}|{8}|{9}|{10}|{11}|{12}|{13}|{14}",
                cfg.Style, cfg.Orientation, cfg.TiltAngleDeg, cfg.LayerMode, cfg.HoverEffect,
                cfg.IconSize, cfg.IconSpacing, cfg.BottomMarginPx, cfg.HorizontalOffsetPx,
                cfg.DockOpacity, cfg.BackdropRadius, cfg.ShowReflection, cfg.ShowLaunchpadButton,
                cfg.ShowControlCenterButton, itemCount);
        }

        public void RebuildDockIfChanged()
        {
            var cfg = _engine != null && _engine.Config != null ? _engine.Config.Dock : null;
            string sig = ComputeDockConfigSig(cfg);
            if (string.Equals(sig, _lastDockConfigSig, StringComparison.Ordinal))
                return;
            RebuildDock();
        }

        public void RefreshLiquidGlassBackdrop()
        {
            var cfg = _engine != null && _engine.Config != null ? _engine.Config.Dock : null;
            if (cfg == null) return;
            string style = NormalizeDockSkin(cfg.Style);
            bool enableRefract = _engine.Config.Widgets == null || _engine.Config.Widgets.EnableWallpaperRefraction;
            if (style == "reflection" || _pillBackdrop == null || _pillBackdrop.Visibility != Visibility.Visible || !enableRefract)
            {
                _pillGpuEnabled = false;
                if (_pillGlassRect != null) _pillGlassRect.Visibility = Visibility.Collapsed;
                ReleaseDockGpuSubscription();
                return;
            }

            if (_pillShader != null && LiquidGlassShaderEffect.IsSupported)
            {
                _pillGpuEnabled = true;
                _pillShader.ApplySkin(style, false);
                EnsureDockGpuSubscription();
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
            int pw = Math.Max(36, (int)Math.Round(pillW * _dpiX));
            int ph = Math.Max(24, (int)Math.Round(pillH * _dpiY));
            double radPx = Math.Min(Math.Min(pw, ph) * 0.495, Math.Max(22.0, cfg.BackdropRadius) * _dpiX);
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
                catch (Exception diagEx) { DiagLog.Swallow("DockBarWindow.RefreshLiquidGlassBackdrop", diagEx); }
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

        private void EnsureDockGpuSubscription()
        {
            if (_pillGpuSubscribed) return;
            _pillGpuSubscribed = true;
            SharedWallpaperTextureHub.RegisterConsumer(Dispatcher);
            SharedWallpaperTextureHub.TextureUpdated += OnDockSharedTextureUpdated;
        }

        private void ReleaseDockGpuSubscription()
        {
            if (!_pillGpuSubscribed) return;
            _pillGpuSubscribed = false;
            SharedWallpaperTextureHub.TextureUpdated -= OnDockSharedTextureUpdated;
            SharedWallpaperTextureHub.UnregisterConsumer();
        }

        private void OnDockSharedTextureUpdated()
        {
            if (!_pillGpuEnabled) return;
            if (Dispatcher.CheckAccess()) UpdatePillGpuShaderRect();
            else Dispatcher.BeginInvoke(new Action(UpdatePillGpuShaderRect));
        }

        private void UpdatePillGpuShaderRect()
        {
            if (!_pillGpuEnabled || _pillShader == null || _pillBackdrop == null || _pillBackdrop.Visibility != Visibility.Visible)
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

            var cfg = _engine != null && _engine.Config != null ? _engine.Config.Dock : null;
            double radiusDip = cfg != null ? Math.Max(22.0, cfg.BackdropRadius) : 22.0;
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

        public static void RefreshLiquidBackdropActiveInstance()
        {
            var inst = _activeInstance;
            if (inst == null) return;
            try
            {
                if (inst.Dispatcher.CheckAccess()) inst.RefreshLiquidGlassBackdrop();
                else inst.Dispatcher.BeginInvoke(new Action(inst.RefreshLiquidGlassBackdrop));
            }
            catch (Exception diagEx) { DiagLog.Swallow("DockBarWindow.RefreshLiquidBackdropActiveInstance", diagEx); }
        }

        public void RefreshRunningIndicators()
        {
            if (_isClosed) return;
            var cfg = _engine != null && _engine.Config != null ? _engine.Config.Dock : null;
            bool showDots = cfg != null && cfg.ShowRunningIndicator;
            if (!showDots)
            {
                for (int i = 0; i < _slots.Count; i++)
                {
                    if (_slots[i].RunningDot != null)
                        _slots[i].RunningDot.Visibility = Visibility.Collapsed;
                }
                return;
            }

            bool hasTrackedSlots = false;
            for (int i = 0; i < _slots.Count; i++)
            {
                var sl = _slots[i];
                if (sl.RunningDot != null && !string.IsNullOrEmpty(sl.ExecutableName))
                {
                    hasTrackedSlots = true;
                    break;
                }
            }
            if (!hasTrackedSlots) return;

            Interlocked.Exchange(ref _runningProbeDirty, 1);
            if (Interlocked.CompareExchange(ref _runningProbeInFlight, 1, 0) != 0)
                return;

            var disp = Dispatcher;
            Task.Run(delegate
            {
                try
                {
                    while (!_isClosed && Interlocked.Exchange(ref _runningProbeDirty, 0) != 0)
                    {
                        var running = RunningAppLinker.SnapshotRunningAppWindows(true);
                        if (_isClosed) break;
                        disp.BeginInvoke(new Action(delegate
                        {
                            if (_isClosed) return;
                            var curCfg = _engine != null && _engine.Config != null ? _engine.Config.Dock : null;
                            bool show = curCfg != null && curCfg.ShowRunningIndicator;
                            for (int i = 0; i < _slots.Count; i++)
                            {
                                var sl = _slots[i];
                                if (sl.RunningDot == null || string.IsNullOrEmpty(sl.ExecutableName)) continue;
                                sl.RunningDot.Visibility = (show && RunningAppLinker.ContainsRunningExe(running, sl.ExecutableName))
                                    ? Visibility.Visible
                                    : Visibility.Collapsed;
                            }
                        }));
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("DockBarWindow.RefreshRunningIndicators", diagEx); }
                finally
                {
                    Interlocked.Exchange(ref _runningProbeInFlight, 0);
                    if (!_isClosed && Interlocked.CompareExchange(ref _runningProbeDirty, 0, 0) != 0)
                    {
                        disp.BeginInvoke(new Action(delegate { if (!_isClosed) RefreshRunningIndicators(); }));
                    }
                }
            });
        }

        public void ToggleSummonPeek()
        {
            if (!IsVisible)
            {
                Show();
                ApplyPosition();
            }
            try
            {
                IntPtr hwnd = new WindowInteropHelper(this).Handle;
                if (hwnd != IntPtr.Zero)
                {
                    if (Topmost)
                    {
                        Topmost = false;
                        ApplyLayerMode();
                    }
                    else
                    {
                        Topmost = true;
                        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("DockBarWindow.ToggleSummonPeek", diagEx); }
        }

        internal static Action<string, double> ExternalLiveSyncHandler;

        public static void RepositionActiveInstance()
        {
            var inst = _activeInstance;
            if (inst == null)
            {
                Action<string, double> ext = ExternalLiveSyncHandler;
                if (ext != null) ext("reposition", 0.0);
                return;
            }
            try
            {
                if (inst.Dispatcher.CheckAccess()) inst.ApplyPosition();
                else inst.Dispatcher.BeginInvoke(new Action(inst.ApplyPosition));
            }
            catch (Exception diagEx) { DiagLog.Swallow("DockBarWindow.RepositionActiveInstance", diagEx); }
        }

        public static void RefreshActiveInstance()
        {
            var inst = _activeInstance;
            if (inst == null)
            {
                Action<string, double> ext = ExternalLiveSyncHandler;
                if (ext != null) ext("refresh", 0.0);
                return;
            }
            try
            {
                if (inst.Dispatcher.CheckAccess()) inst.RebuildDock();
                else inst.Dispatcher.BeginInvoke(new Action(inst.RebuildDock));
            }
            catch (Exception diagEx) { DiagLog.Swallow("DockBarWindow.RefreshActiveInstance", diagEx); }
        }

        public static void UpdateTiltActiveInstance(double angleDeg)
        {
            var inst = _activeInstance;
            if (inst == null)
            {
                Action<string, double> ext = ExternalLiveSyncHandler;
                if (ext != null) ext("tilt", angleDeg);
                return;
            }
            try
            {
                if (inst.Dispatcher.CheckAccess()) inst.ApplyTiltLive(angleDeg);
                else inst.Dispatcher.BeginInvoke(new Action(delegate { inst.ApplyTiltLive(angleDeg); }));
            }
            catch (Exception diagEx) { DiagLog.Swallow("DockBarWindow.UpdateTiltActiveInstance", diagEx); }
        }

        public void ApplyTiltLive(double angleDeg)
        {
            double clamped = Math.Max(-45.0, Math.Min(45.0, angleDeg));
            if (Math.Abs(clamped) > _allocatedTiltDeg + 0.05)
            {
                RebuildDock();
                return;
            }
            _tiltDeg = clamped;
            _barRotateTransform.Angle = clamped;
            if (_tooltipArrowDown != null)
            {
                _tooltipArrowDown.Visibility = (_isVertical || Math.Abs(_tiltDeg) > 1.0) ? Visibility.Collapsed : Visibility.Visible;
            }
            _tooltipPositioned = false;
        }

        public void ApplyPosition()
        {
            var cfg = _engine.Config.Dock ?? new DockBarConfig();
            string style = string.IsNullOrEmpty(cfg.Style) ? "reflection" : cfg.Style;
            bool vertical = string.Equals(cfg.Orientation, "vertical", StringComparison.OrdinalIgnoreCase);
            var m = Win32Desktop.GetFastScreenMetrics();
            double dpiX = m.DpiScaleX > 0.1 ? m.DpiScaleX : 1.0;
            double dpiY = m.DpiScaleY > 0.1 ? m.DpiScaleY : 1.0;
            double screenDipW = m.ScreenW / dpiX;
            double screenDipH = m.ScreenH / dpiY;

            double restSpan = 0;
            if (cfg.Items != null)
            {
                for (int i = 0; i < cfg.Items.Count; i++)
                    restSpan += (cfg.Items[i].Kind == "separator") ? (1 + _iconGap * 1.4) : (_baseSize + _iconGap);
            }
            bool isPill = (NormalizeDockSkin(style) != "reflection");
            double visualBarW = vertical
                ? (_baseSize + (isPill ? 16.0 : 4.0))
                : (restSpan + (isPill ? 32.0 : 8.0));
            double visualBarH = vertical
                ? (restSpan + (isPill ? 32.0 : 8.0))
                : (_baseSize + (isPill ? 18.0 : 0.0) + (_refHeight > 0 ? (_refHeight + Math.Max(0, _refGap)) : 0.0));

            double maxOffsetX = Math.Max(0.0, (screenDipW - visualBarW) / 2.0);
            double offsetX = Math.Max(-maxOffsetX, Math.Min(maxOffsetX, cfg.HorizontalOffsetPx));

            // Dual-mode WinRust compatibility: ensure Dock clears a permanently docked bottom WinRust topbar
            // using Math.Max (never additive + extBottomInsetDip!) and never bounce up/down when topbar is in auto-hide mode!
            bool tbAutoHide = _engine.Config.TaskbarBeauty != null && _engine.Config.TaskbarBeauty.AutoHideTaskbar;
            double extBottomInsetDip = 0.0;
            if (!tbAutoHide)
            {
                PixelRect primBoundsPx, primWorkPx;
                ExternalBarInfo extBar;
                WinRustCompat.GetEffectivePrimaryMonitorInfo(out primBoundsPx, out primWorkPx, out extBar);
                extBottomInsetDip = WinRustCompat.ComputeBottomDockAvoidancePx(primBoundsPx, extBar, 6) / dpiY;
            }

            double maxBottomMargin = Math.Max(0.0, screenDipH - visualBarH);
            double desiredBottomMargin = Math.Max(cfg.BottomMarginPx, extBottomInsetDip);
            double bottomMargin = Math.Max(0.0, Math.Min(maxBottomMargin, desiredBottomMargin));

            Left = Math.Round((screenDipW - _winW) / 2.0 + offsetX);
            Top = Math.Round(screenDipH - bottomMargin - _visualRestBottom);
            RefreshLiquidGlassBackdrop();
        }

        /// <summary>
        /// Computes non-overlapping centers from each slot's live CurrentScale,
        /// updating ONLY GPU RenderTransforms (zero Canvas.SetLeft/Top layout passes per frame!).
        /// </summary>
        private void LayoutSlotsFrame()
        {
            double totalLiveSpan = 0;
            for (int i = 0; i < _slots.Count; i++)
            {
                var sl = _slots[i];
                totalLiveSpan += sl.IsSeparator ? (1 + _iconGap * 1.4) : (_baseSize * sl.CurrentScale + _iconGap);
            }

            if (_isVertical)
            {
                double curY = (_winH - totalLiveSpan) / 2.0;
                for (int i = 0; i < _slots.Count; i++)
                {
                    var sl = _slots[i];
                    if (sl.IsSeparator)
                    {
                        double adv = 1 + _iconGap * 1.4;
                        sl.LiveCenterY = curY + adv / 2.0;
                        sl.LiveCenterX = _baselineX;
                        if (sl.MainTranslate != null) sl.MainTranslate.Y = sl.LiveCenterY - sl.RestCenterY;
                        curY += adv;
                        continue;
                    }
                    double advH = _baseSize * sl.CurrentScale + _iconGap;
                    sl.LiveCenterY = curY + advH / 2.0;
                    sl.LiveCenterX = _baselineX;
                    bool atRest = Math.Abs(sl.CurrentScale - 1.0) < 0.004 && Math.Abs(sl.CurrentLift) < 0.05;
                    double targetTop = sl.LiveCenterY - _baseSize / 2.0;
                    double dy = atRest ? (Math.Round(targetTop) - sl.RestTop) : (targetTop - sl.RestTop);
                    sl.MainTranslate.X = 0.0;
                    sl.MainTranslate.Y = dy;
                    sl.MainScale.ScaleX = sl.CurrentScale;
                    sl.MainScale.ScaleY = sl.CurrentScale;
                    int mainZ = 100 + (int)Math.Round(sl.CurrentScale * 100);
                    if (sl.LastMainZ != mainZ) { sl.LastMainZ = mainZ; Panel.SetZIndex(sl.MainHost, mainZ); }
                    curY += advH;
                }
                if (Math.Abs(totalLiveSpan - _lastLiveTotalSpan) > 0.35)
                {
                    _lastLiveTotalSpan = totalLiveSpan;
                    double stripW = _baseSize + 14;
                    double stripH = totalLiveSpan + 28;
                    double stripLeft = _baselineX - stripW / 2.0;
                    double stripTop = (_winH - stripH) / 2.0;
                    ApplyPillBoundsGpu(stripLeft, stripTop, stripW, stripH);
                }
                return;
            }

            double curX = (_winW - totalLiveSpan) / 2.0;
            for (int i = 0; i < _slots.Count; i++)
            {
                var sl = _slots[i];
                if (sl.IsSeparator)
                {
                    double adv = 1 + _iconGap * 1.4;
                    sl.LiveCenterX = curX + adv / 2.0;
                    sl.LiveCenterY = sl.RestCenterY;
                    if (sl.MainTranslate != null)
                        sl.MainTranslate.X = sl.LiveCenterX - sl.RestCenterX;
                    curX += adv;
                    continue;
                }

                double advW = _baseSize * sl.CurrentScale + _iconGap;
                sl.LiveCenterX = curX + advW / 2.0;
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

                curX += advW;
            }

            if (Math.Abs(totalLiveSpan - _lastLiveTotalSpan) > 0.35)
            {
                _lastLiveTotalSpan = totalLiveSpan;
                double stripW = totalLiveSpan + 28;
                bool isLiquidDock = _engine != null && _engine.Config != null && _engine.Config.Dock != null
                    && NormalizeDockSkin(_engine.Config.Dock.Style) != "reflection";
                double stripH = _baseSize + (_refHeight > 0 ? (_refHeight + Math.Max(0, _refGap)) : 0) + (isLiquidDock ? 18 : 14);
                double stripLeft = (_winW - stripW) / 2.0;
                double stripTop = _baselineY - _baseSize - (isLiquidDock ? 9 : 7);
                ApplyPillBoundsGpu(stripLeft, stripTop, stripW, stripH);
            }
        }

        private void ApplyPillBoundsGpu(double stripLeft, double stripTop, double stripW, double stripH)
        {
            _livePillLeft = stripLeft;
            _livePillTop = stripTop;
            _livePillW = stripW;
            _livePillH = stripH;

            if (_restPillW <= 0 || _restPillH <= 0)
            {
                _restPillLeft = stripLeft;
                _restPillTop = stripTop;
                _restPillW = stripW;
                _restPillH = stripH;

                _hitStrip.Width = stripW;
                _hitStrip.Height = stripH;
                Canvas.SetLeft(_hitStrip, stripLeft);
                Canvas.SetTop(_hitStrip, stripTop);

                if (_pillBackdrop.Visibility == Visibility.Visible)
                {
                    _pillBackdrop.Width = stripW;
                    _pillBackdrop.Height = stripH;
                    Canvas.SetLeft(_pillBackdrop, stripLeft);
                    Canvas.SetTop(_pillBackdrop, stripTop);
                }

                _pillScale.ScaleX = 1.0;
                _pillScale.ScaleY = 1.0;
                _pillTranslate.X = 0.0;
                _pillTranslate.Y = 0.0;
            }
            else
            {
                _pillScale.ScaleX = stripW / _restPillW;
                _pillScale.ScaleY = stripH / _restPillH;
                _pillTranslate.X = (stripLeft + stripW * 0.5) - (_restPillLeft + _restPillW * 0.5);
                _pillTranslate.Y = (stripTop + stripH * 0.5) - (_restPillTop + _restPillH * 0.5);
            }

            if (_pillBackdrop.Visibility == Visibility.Visible)
            {
                UpdatePillGpuShaderRect();
            }
        }

        private FrameworkElement CreateIconElement(DockItemConfig item, int size)
        {
            int targetPx = IconService.ComputeTargetIconPixelSize(size, _dpiX);
            if (item.Kind == "sys")
            {
                if (item.Target == "launchpad") return BuildLaunchpadGridIcon(size);
                if (item.Target == "control_center") return BuildControlCenterToggleIcon(size);
                if (item.Target == "start") return BuildStartVectorIcon(size, false);
                if (item.Target == "showdesktop") return BuildStartVectorIcon(size, true);
                if (item.Target == "toggleicons") return BuildBadgeVectorIcon(size, "#0EA5E9", "#0369A1", "👁");
                if (item.Target == "taskview") return BuildTaskViewVectorIcon(size);
                if (item.Target == "power") return BuildPowerVectorIcon(size);
                if (item.Target == "deskpilot") return BuildSettingsGearVectorIcon(size, _dpiX);
                if (item.Target == "thispc") return BuildBadgeVectorIcon(size, "#38BDF8", "#1D4ED8", "💻");
                if (item.Target == "screenshot") return BuildBadgeVectorIcon(size, "#F59E0B", "#B45309", "✂");
                if (item.Target == "settings") return BuildBadgeVectorIcon(size, "#64748B", "#334155", "⚙");
                if (item.Target == "taskmgr") return BuildBadgeVectorIcon(size, "#10B981", "#047857", "📈");
                if (item.Target == "run") return BuildBadgeVectorIcon(size, "#8B5CF6", "#5B21B6", "▶");
                if (item.Target == "clipboard") return BuildBadgeVectorIcon(size, "#EC4899", "#9D174D", "📋");
                if (item.Target == "lock") return BuildBadgeVectorIcon(size, "#F97316", "#C2410C", "🔒");
                if (item.Target == "recycle")
                {
                    BitmapSource rb = IconService.GetRecycleBinIcon(false, targetPx);
                    if (rb != null)
                    {
                        var rImg = new Image { Source = rb, Width = size, Height = size, Stretch = Stretch.Uniform };
                        RenderOptions.SetBitmapScalingMode(rImg, BitmapScalingMode.Fant);
                        return rImg;
                    }
                    return BuildRecycleFallbackIcon(size);
                }
            }

            var img = new Image
            {
                Width = size,
                Height = size,
                Stretch = Stretch.Uniform
            };
            RenderOptions.SetBitmapScalingMode(img, BitmapScalingMode.Fant);

            if (!string.IsNullOrEmpty(item.Target))
            {
                BitmapSource cachedBmp;
                if (IconService.TryGetCachedDockIcon(item.Target, targetPx, out cachedBmp))
                {
                    img.Source = cachedBmp;
                }
                else
                {
                    string key = item.Target;
                    IconService.GetDockIconAsync(key, targetPx).ContinueWith(delegate(Task<BitmapSource> t)
                    {
                        if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                        {
                            BitmapSource bmp = t.Result;
                            Dispatcher.BeginInvoke(new Action(delegate
                            {
                                img.Source = bmp;
                            }));
                        }
                    });
                }
            }

            return img;
        }

        /// <summary>
        /// Renders a crisp, proportional miniature of any DockItemConfig for the 2D desktop blueprint preview
        /// (exact 1:1 visual parity with live desktop Dock icons, zero duplicated icon code!).
        /// </summary>
        internal static FrameworkElement CreateBlueprintMiniVisual(DockItemConfig item, double size, System.Windows.Threading.Dispatcher disp)
        {
            int px = Math.Max(6, (int)Math.Round(size));
            int targetPx = IconService.ComputeTargetIconPixelSize(size, 1.0);
            if (item == null) return new Border { Width = size, Height = size };
            if (item.Kind == "sys")
            {
                if (item.Target == "launchpad") return BuildLaunchpadGridIcon(px);
                if (item.Target == "control_center") return BuildControlCenterToggleIcon(px);
                if (item.Target == "start") return BuildStartVectorIcon(px, false);
                if (item.Target == "showdesktop") return BuildStartVectorIcon(px, true);
                if (item.Target == "toggleicons") return BuildBadgeVectorIcon(px, "#0EA5E9", "#0369A1", "👁");
                if (item.Target == "taskview") return BuildTaskViewVectorIcon(px);
                if (item.Target == "power") return BuildPowerVectorIcon(px);
                if (item.Target == "deskpilot") return BuildSettingsGearVectorIcon(px, 1.0);
                if (item.Target == "thispc") return BuildBadgeVectorIcon(px, "#38BDF8", "#1D4ED8", "💻");
                if (item.Target == "screenshot") return BuildBadgeVectorIcon(px, "#F59E0B", "#B45309", "✂");
                if (item.Target == "settings") return BuildBadgeVectorIcon(px, "#64748B", "#334155", "⚙");
                if (item.Target == "taskmgr") return BuildBadgeVectorIcon(px, "#10B981", "#047857", "📈");
                if (item.Target == "run") return BuildBadgeVectorIcon(px, "#8B5CF6", "#5B21B6", "▶");
                if (item.Target == "clipboard") return BuildBadgeVectorIcon(px, "#EC4899", "#9D174D", "📋");
                if (item.Target == "lock") return BuildBadgeVectorIcon(px, "#F97316", "#C2410C", "🔒");
                if (item.Target == "recycle")
                {
                    BitmapSource rb = IconService.GetRecycleBinIcon(false, targetPx);
                    if (rb != null)
                    {
                        var rImg = new Image { Source = rb, Width = size, Height = size, Stretch = Stretch.Uniform };
                        RenderOptions.SetBitmapScalingMode(rImg, BitmapScalingMode.Fant);
                        return rImg;
                    }
                    return BuildRecycleFallbackIcon(px);
                }
            }

            var img = new Image { Width = size, Height = size, Stretch = Stretch.Uniform };
            RenderOptions.SetBitmapScalingMode(img, BitmapScalingMode.Fant);
            if (!string.IsNullOrEmpty(item.Target))
            {
                BitmapSource cachedBmp;
                if (IconService.TryGetCachedDockIcon(item.Target, targetPx, out cachedBmp))
                {
                    img.Source = cachedBmp;
                }
                else if (disp != null)
                {
                    string key = item.Target;
                    IconService.GetDockIconAsync(key, targetPx).ContinueWith(delegate(Task<BitmapSource> t)
                    {
                        if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                        {
                            BitmapSource bmp = t.Result;
                            disp.BeginInvoke(new Action(delegate
                            {
                                img.Source = bmp;
                            }));
                        }
                    });
                }
            }
            return img;
        }

        private static FrameworkElement BuildLaunchpadGridIcon(int size)
        {
            var g = new Grid { Width = size, Height = size };
            var vb = new Viewbox { Width = size * 0.72, Height = size * 0.72 };
            var c = new Canvas { Width = 96, Height = 96 };
            Brush dot = Brushes.White;
            for (int r = 0; r < 3; r++)
            {
                for (int col = 0; col < 3; col++)
                {
                    var sq = new Rectangle { Width = 22, Height = 22, RadiusX = 6, RadiusY = 6, Fill = dot };
                    Canvas.SetLeft(sq, 6 + col * 31);
                    Canvas.SetTop(sq, 6 + r * 31);
                    c.Children.Add(sq);
                }
            }
            vb.Child = c;
            g.Children.Add(vb);
            return g;
        }

        private static FrameworkElement BuildControlCenterToggleIcon(int size)
        {
            var g = new Grid { Width = size, Height = size };
            var vb = new Viewbox { Width = size * 0.76, Height = size * 0.76 };
            var c = new Canvas { Width = 96, Height = 96 };
            // Top slider track (knob left)
            var t1 = new Rectangle { Width = 78, Height = 28, RadiusX = 14, RadiusY = 14, Fill = new SolidColorBrush(Color.FromArgb(225, 255, 255, 255)) };
            Canvas.SetLeft(t1, 9); Canvas.SetTop(t1, 14);
            var k1 = new Ellipse { Width = 20, Height = 20, Fill = new SolidColorBrush(Color.FromRgb(42, 48, 60)) };
            Canvas.SetLeft(k1, 13); Canvas.SetTop(k1, 18);
            // Bottom slider track (knob right)
            var t2 = new Rectangle { Width = 78, Height = 28, RadiusX = 14, RadiusY = 14, Fill = new SolidColorBrush(Color.FromArgb(225, 255, 255, 255)) };
            Canvas.SetLeft(t2, 9); Canvas.SetTop(t2, 54);
            var k2 = new Ellipse { Width = 20, Height = 20, Fill = new SolidColorBrush(Color.FromRgb(42, 48, 60)) };
            Canvas.SetLeft(k2, 63); Canvas.SetTop(k2, 58);
            c.Children.Add(t1); c.Children.Add(k1); c.Children.Add(t2); c.Children.Add(k2);
            vb.Child = c;
            g.Children.Add(vb);
            return g;
        }

        private static FrameworkElement BuildStartVectorIcon(int size, bool whiteStyle)
        {
            var g = new Grid { Width = size, Height = size };
            var vb = new Viewbox { Width = size * 0.88, Height = size * 0.88 };
            var c = new Canvas { Width = 100, Height = 100 };
            Brush brush = whiteStyle
                ? (Brush)new LinearGradientBrush(Colors.White, Color.FromRgb(215, 226, 240), 45)
                : (Brush)new LinearGradientBrush(Color.FromRgb(40, 178, 255), Color.FromRgb(0, 120, 215), 45);
            c.Children.Add(new Polygon { Fill = brush, Points = new PointCollection(new[] { new Point(6, 17), new Point(44, 12), new Point(44, 47), new Point(6, 47) }) });
            c.Children.Add(new Polygon { Fill = brush, Points = new PointCollection(new[] { new Point(50, 11), new Point(94, 5), new Point(94, 47), new Point(50, 47) }) });
            c.Children.Add(new Polygon { Fill = brush, Points = new PointCollection(new[] { new Point(6, 53), new Point(44, 53), new Point(44, 88), new Point(6, 83) }) });
            c.Children.Add(new Polygon { Fill = brush, Points = new PointCollection(new[] { new Point(50, 53), new Point(94, 53), new Point(94, 95), new Point(50, 89) }) });
            vb.Child = c;
            g.Children.Add(vb);
            return g;
        }

        private static FrameworkElement BuildBadgeVectorIcon(int size, string topHex, string botHex, string glyph)
        {
            var cTop = (Color)ColorConverter.ConvertFromString(topHex);
            var cBot = (Color)ColorConverter.ConvertFromString(botHex);
            var bd = new Border
            {
                Width = size * 0.88,
                Height = size * 0.88,
                CornerRadius = new CornerRadius(size * 0.24),
                Background = new LinearGradientBrush(cTop, cBot, 60),
                BorderBrush = new SolidColorBrush(Color.FromArgb(135, 255, 255, 255)),
                BorderThickness = new Thickness(1.2),
                Child = new TextBlock
                {
                    Text = glyph,
                    FontSize = size * 0.48,
                    Foreground = Brushes.White,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                }
            };
            var g = new Grid { Width = size, Height = size };
            g.Children.Add(bd);
            return g;
        }

        private static FrameworkElement BuildTaskViewVectorIcon(int size)
        {
            var g = new Grid { Width = size, Height = size };
            var vb = new Viewbox { Width = size * 0.86, Height = size * 0.86 };
            var c = new Canvas { Width = 100, Height = 100 };
            var stroke = new SolidColorBrush(Color.FromRgb(236, 242, 248));
            var r1 = new Rectangle { Width = 54, Height = 44, Stroke = stroke, StrokeThickness = 5, RadiusX = 4, RadiusY = 4, Fill = new SolidColorBrush(Color.FromArgb(40, 255, 255, 255)) };
            Canvas.SetLeft(r1, 8); Canvas.SetTop(r1, 34);
            var r2 = new Rectangle { Width = 54, Height = 44, Stroke = stroke, StrokeThickness = 5, RadiusX = 4, RadiusY = 4, Fill = new SolidColorBrush(Color.FromArgb(65, 255, 255, 255)) };
            Canvas.SetLeft(r2, 34); Canvas.SetTop(r2, 18);
            c.Children.Add(r1);
            c.Children.Add(r2);
            vb.Child = c;
            g.Children.Add(vb);
            return g;
        }

        private static FrameworkElement BuildPowerVectorIcon(int size)
        {
            var g = new Grid { Width = size, Height = size };
            var vb = new Viewbox { Width = size * 0.86, Height = size * 0.86 };
            var c = new Canvas { Width = 100, Height = 100 };
            var stroke = new LinearGradientBrush(Colors.White, Color.FromRgb(203, 213, 225), 90);
            var arc = new System.Windows.Shapes.Path
            {
                Stroke = stroke,
                StrokeThickness = 9,
                StrokeStartLineCap = PenLineCap.Round,
                StrokeEndLineCap = PenLineCap.Round,
                Data = Geometry.Parse("M 31,26 A 33,33 0 1 0 69,26")
            };
            var line = new Line
            {
                X1 = 50, Y1 = 12, X2 = 50, Y2 = 48,
                Stroke = stroke,
                StrokeThickness = 9,
                StrokeStartLineCap = PenLineCap.Round,
                StrokeEndLineCap = PenLineCap.Round
            };
            c.Children.Add(arc);
            c.Children.Add(line);
            vb.Child = c;
            g.Children.Add(vb);
            return g;
        }

        private static FrameworkElement BuildSettingsGearVectorIcon(int size, double dpiScale = 1.0)
        {
            int targetPx = IconService.ComputeTargetIconPixelSize(size, dpiScale);
            BitmapSource brand = IconService.GetDeskPilotBrandIcon(targetPx);
            if (brand != null)
            {
                var img = new Image
                {
                    Source = brand,
                    Width = size * 0.94,
                    Height = size * 0.94,
                    Stretch = Stretch.Uniform
                };
                RenderOptions.SetBitmapScalingMode(img, BitmapScalingMode.Fant);
                var host = new Grid { Width = size, Height = size };
                host.Children.Add(img);
                return host;
            }

            var bd = new Border
            {
                Width = size * 0.88,
                Height = size * 0.88,
                CornerRadius = new CornerRadius(size * 0.24),
                Background = new LinearGradientBrush(Color.FromRgb(10, 18, 34), Color.FromRgb(15, 29, 50), 45),
                BorderBrush = new SolidColorBrush(Color.FromArgb(200, 56, 189, 248)),
                BorderThickness = new Thickness(1.4),
                Child = new TextBlock
                {
                    Text = "DP",
                    FontSize = size * 0.42,
                    FontWeight = FontWeights.Bold,
                    Foreground = Brushes.White,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                }
            };
            var g = new Grid { Width = size, Height = size };
            g.Children.Add(bd);
            return g;
        }

        private static FrameworkElement BuildRecycleFallbackIcon(int size)
        {
            var bd = new Border
            {
                Width = size * 0.86,
                Height = size * 0.86,
                CornerRadius = new CornerRadius(10),
                Background = new SolidColorBrush(Color.FromArgb(200, 226, 232, 240)),
                Child = new TextBlock
                {
                    Text = "♻",
                    FontSize = size * 0.52,
                    Foreground = new SolidColorBrush(Color.FromRgb(14, 116, 144)),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                }
            };
            var g = new Grid { Width = size, Height = size };
            g.Children.Add(bd);
            return g;
        }

        // --- Smooth Non-Overlapping Wave & Multi-Effect Engine (Locked VSync + Rotated Inverse Hit-Testing!) ---

    }
}
