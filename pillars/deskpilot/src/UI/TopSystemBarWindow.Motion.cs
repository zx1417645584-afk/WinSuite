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
        // --- Smooth Non-Overlapping Wave & Multi-Effect Engine (Locked VSync + Rotated Inverse Hit-Testing!) ---

        private void ToUnrotatedBarPoint(double winX, double winY, out double barX, out double barY)
        {
            if (Math.Abs(_tiltDeg) < 0.05)
            {
                barX = winX;
                barY = winY;
                return;
            }
            double rad = -_tiltDeg * Math.PI / 180.0;
            double cos = Math.Cos(rad);
            double sin = Math.Sin(rad);
            double dx = winX - _rotCenterX;
            double dy = winY - _rotCenterY;
            barX = _rotCenterX + dx * cos - dy * sin;
            barY = _rotCenterY + dx * sin + dy * cos;
        }

        private void ToRotatedWindowPoint(double barX, double barY, out double winX, out double winY)
        {
            if (Math.Abs(_tiltDeg) < 0.05)
            {
                winX = barX;
                winY = barY;
                return;
            }
            double rad = _tiltDeg * Math.PI / 180.0;
            double cos = Math.Cos(rad);
            double sin = Math.Sin(rad);
            double dx = barX - _rotCenterX;
            double dy = barY - _rotCenterY;
            winX = _rotCenterX + dx * cos - dy * sin;
            winY = _rotCenterY + dx * sin + dy * cos;
        }

        private void OnBarMouseEnter(object sender, MouseEventArgs e)
        {
            var pos = e.GetPosition(_rootCanvas);
            double bx, by;
            ToUnrotatedBarPoint(pos.X, pos.Y, out bx, out by);
            _mouseInside = true;
            _mouseX = bx;
            _mouseY = by;
            if (!_hasSmoothMouse) { _smoothMouseX = bx; _smoothMouseY = by; _hasSmoothMouse = true; }
            EnsureRenderingHooked();
        }

        private void OnBarMouseMove(object sender, MouseEventArgs e)
        {
            var pos = e.GetPosition(_rootCanvas);
            double bx, by;
            ToUnrotatedBarPoint(pos.X, pos.Y, out bx, out by);
            _mouseInside = true;
            _mouseX = bx;
            _mouseY = by;
            if (!_hasSmoothMouse) { _smoothMouseX = bx; _smoothMouseY = by; _hasSmoothMouse = true; }
            EnsureRenderingHooked();
        }

        private void OnBarMouseLeave(object sender, MouseEventArgs e)
        {
            UpdateMouseStateFromHardwareCursor();
            EnsureRenderingHooked();
        }

        private void UpdateMouseStateFromHardwareCursor()
        {
            POINT pt;
            if (!GetCursorPos(out pt)) return;
            bool inside = false;
            double localX = 0, localY = 0;

            // Stop 60-165Hz hover animation immediately whenever TopSystemBar is hidden or occluded by another window!
            if (IsVisible && Visibility == Visibility.Visible && Win32Desktop.IsPointOnWindowOrDesktop(pt.X, pt.Y, _registeredHwnd))
            {
                double winX = (pt.X / _dpiX) - Left;
                double winY = (pt.Y / _dpiY) - Top;
                ToUnrotatedBarPoint(winX, winY, out localX, out localY);

                if (_isVertical)
                {
                    double activeH = _lastLiveTotalSpan > 0 ? (_lastLiveTotalSpan + 34) : _winH;
                    double minY = Math.Max(0, (_winH - activeH) / 2.0);
                    double maxY = Math.Min(_winH, minY + activeH);
                    double halfW = _baseSize * 1.15 + 18;
                    inside = localX >= (_baselineX - halfW) && localX <= (_baselineX + halfW) && localY >= minY && localY <= maxY;
                }
                else
                {
                    double activeW = _lastLiveTotalSpan > 0 ? (_lastLiveTotalSpan + 34) : _winW;
                    double minX = Math.Max(0, (_winW - activeW) / 2.0);
                    double maxX = Math.Min(_winW, minX + activeW);
                    double minY = Math.Max(0, _baselineY - _baseSize * 1.85 - 20);
                    double maxY = _baselineY + (_refHeight > 0 ? (_refHeight + Math.Max(0, _refGap)) : 0) + 16;
                    inside = localX >= minX && localX <= maxX && localY >= minY && localY <= maxY;
                }
            }

            if (inside)
            {
                _mouseInside = true;
                _mouseX = localX;
                _mouseY = localY;
                if (!_hasSmoothMouse) { _smoothMouseX = localX; _smoothMouseY = localY; _hasSmoothMouse = true; }
            }
            else if (_mouseInside)
            {
                _mouseInside = false;
                _hasSmoothMouse = false;
                _hoveredIndex = -1;
                _tooltipPositioned = false;
                _tooltipContainer.Visibility = Visibility.Collapsed;
            }
        }

        private void OnBarClosed(object sender, EventArgs e)
        {
            _isClosed = true;
            ReleaseTopBarGpuSubscription();
            if (ReferenceEquals(_activeInstance, this)) _activeInstance = null;
            if (_registeredHwnd != IntPtr.Zero)
            {
                Win32Desktop.UnregisterDesktopOverlay(_registeredHwnd);
                _registeredHwnd = IntPtr.Zero;
            }
            if (_isRenderingHooked)
            {
                CompositionTarget.Rendering -= OnAnimationFrame;
                _isRenderingHooked = false;
                _frameClock.Stop();
            }
        }

        private void EnsureRenderingHooked()
        {
            if (!_isRenderingHooked)
            {
                _isRenderingHooked = true;
                _frameClock.Restart();
                _lastFrameTicks = 0;
                CompositionTarget.Rendering += OnAnimationFrame;
            }
        }

        private void OnAnimationFrame(object sender, EventArgs e)
        {
            long nowTicks = _frameClock.ElapsedTicks;
            double dt = (_lastFrameTicks > 0)
                ? (double)(nowTicks - _lastFrameTicks) / Stopwatch.Frequency
                : (1.0 / 60.0);
            _lastFrameTicks = nowTicks;
            if (dt < 0.001) dt = 0.001;
            if (dt > 0.050) dt = 0.050;

            UpdateMouseStateFromHardwareCursor();

            var cfg = _engine.Config.TopSystemBar ?? new TopSystemBarConfig();
            string effect = string.IsNullOrEmpty(cfg.HoverEffect) ? "magnify" : cfg.HoverEffect;
            double maxScale = Math.Max(1.0, Math.Min(1.80, cfg.HoverScale));
            double influencePx = Math.Max(_baseSize, (_baseSize + _iconGap) * Math.Max(1.0, Math.Min(4.5, cfg.HoverRadius)));
            double maxLift = Math.Max(0, Math.Min(26, cfg.HoverLiftPx));
            double speed = Math.Max(0.08, Math.Min(0.55, cfg.AnimationSpeed > 0.01 ? cfg.AnimationSpeed : 0.26));
            double baseShadowOpacity = Math.Max(0.0, Math.Min(1.0, cfg.IconShadowOpacity));

            double lambda = -Math.Log(1.0 - speed) * 60.0;
            double alpha = 1.0 - Math.Exp(-lambda * dt);

            if (_mouseInside)
            {
                double cursorAlpha = 1.0 - Math.Exp(-42.0 * dt);
                _smoothMouseX += (_mouseX - _smoothMouseX) * cursorAlpha;
                if (Math.Abs(_mouseX - _smoothMouseX) < 0.35) _smoothMouseX = _mouseX;
                _smoothMouseY += (_mouseY - _smoothMouseY) * cursorAlpha;
                if (Math.Abs(_mouseY - _smoothMouseY) < 0.35) _smoothMouseY = _mouseY;
            }
            double waveMouseAxis = _isVertical
                ? (_mouseInside ? _smoothMouseY : _mouseY)
                : (_mouseInside ? _smoothMouseX : _mouseX);

            bool anyMoving = false;
            int closestIdx = -1;
            double closestDist = double.MaxValue;

            for (int i = 0; i < _slots.Count; i++)
            {
                var sl = _slots[i];
                double hitDist = _isVertical ? Math.Abs(_mouseY - sl.LiveCenterY) : Math.Abs(_mouseX - sl.LiveCenterX);
                if (_mouseInside && hitDist < closestDist)
                {
                    closestDist = hitDist;
                    closestIdx = i;
                }

                if (_mouseInside && effect != "none")
                {
                    double restAxis = _isVertical ? sl.RestCenterY : sl.RestCenterX;
                    double dist = Math.Abs(waveMouseAxis - restAxis);
                    if (dist < influencePx)
                    {
                        double norm = dist / influencePx;
                        double wave = Math.Cos(norm * Math.PI * 0.5);
                        double w2 = wave * wave;

                        if (effect == "magnify")
                        {
                            sl.TargetScale = 1.0 + (maxScale - 1.0) * w2;
                            sl.TargetLift = maxLift * w2;
                        }
                        else if (effect == "bounce")
                        {
                            sl.TargetScale = 1.0 + Math.Min(0.12, (maxScale - 1.0) * 0.25) * w2;
                            sl.TargetLift = Math.Max(8, maxLift) * w2;
                        }
                        else if (effect == "glow")
                        {
                            sl.TargetScale = 1.0;
                            sl.TargetLift = 0;
                        }
                    }
                    else
                    {
                        sl.TargetScale = 1.0;
                        sl.TargetLift = 0.0;
                    }
                }
                else
                {
                    sl.TargetScale = 1.0;
                    sl.TargetLift = 0.0;
                }

                double ds = sl.TargetScale - sl.CurrentScale;
                if (Math.Abs(ds) > 0.0025) { sl.CurrentScale += ds * alpha; anyMoving = true; }
                else sl.CurrentScale = sl.TargetScale;

                double dl = sl.TargetLift - sl.CurrentLift;
                if (Math.Abs(dl) > 0.04) { sl.CurrentLift += dl * alpha; anyMoving = true; }
                else sl.CurrentLift = sl.TargetLift;

                if (sl.IconShadow != null)
                {
                    bool wantGlow = _mouseInside && effect == "glow" && hitDist < (_baseSize * 0.65);
                    if (wantGlow != sl.LastGlowActive)
                    {
                        sl.LastGlowActive = wantGlow;
                        if (wantGlow)
                        {
                            sl.IconShadow.Color = Color.FromRgb(125, 211, 252);
                            sl.IconShadow.BlurRadius = 18;
                            sl.IconShadow.ShadowDepth = 0;
                            sl.IconShadow.Opacity = 0.95;
                        }
                        else
                        {
                            sl.IconShadow.Color = Colors.Black;
                            sl.IconShadow.BlurRadius = 6;
                            sl.IconShadow.ShadowDepth = 2;
                            sl.IconShadow.Opacity = baseShadowOpacity * 0.75;
                        }
                    }
                }
            }

            LayoutSlotsFrame();

            bool waveActive = _mouseInside || anyMoving;
            if (_pillBackdrop != null && _pillBackdrop.Visibility == Visibility.Visible)
            {
                if (waveActive && !_pillShadowSuppressed)
                {
                    _pillShadowSuppressed = true;
                    if (_pillBackdrop.Effect != null) _pillBackdrop.Effect = null;
                }
                else if (!waveActive && _pillShadowSuppressed)
                {
                    _pillShadowSuppressed = false;
                    if (_pillRestShadow != null) _pillBackdrop.Effect = _pillRestShadow;
                }
            }

            // Update floating tooltip bubble below hovered icon (zero UpdateLayout stalls!)
            if (_mouseInside && cfg.ShowTooltip && closestIdx >= 0 && closestDist < (_baseSize * _slots[closestIdx].CurrentScale * 0.72))
            {
                var activeSlot = _slots[closestIdx];
                if (_hoveredIndex != closestIdx)
                {
                    _hoveredIndex = closestIdx;
                    _tooltipText.Text = activeSlot.Entry.IsRecycleBin
                        ? "回收站（支持拖入文件删除）"
                        : activeSlot.Entry.Label;
                    _tooltipContainer.Visibility = Visibility.Visible;
                    _tooltipContainer.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
                    _tooltipW = _tooltipContainer.DesiredSize.Width;
                    _tooltipH = _tooltipContainer.DesiredSize.Height;
                }
                if (_tooltipContainer.Visibility == Visibility.Visible)
                {
                    double tipW = _tooltipW > 0 ? _tooltipW : _tooltipContainer.ActualWidth;
                    double tipH = _tooltipH > 0 ? _tooltipH : _tooltipContainer.ActualHeight;
                    double anchorWinX, anchorWinY;
                    ToRotatedWindowPoint(activeSlot.LiveCenterX, activeSlot.LiveCenterY, out anchorWinX, out anchorWinY);

                    double targetX, targetY;
                    if (_isVertical)
                    {
                        bool placeLeft = cfg.HorizontalOffsetPx > 0;
                        double halfBar = (_baseSize * activeSlot.CurrentScale) / 2.0 + (_pillBackdrop.Visibility == Visibility.Visible ? 8 : 4);
                        targetX = placeLeft
                            ? Math.Max(4, anchorWinX - halfBar - tipW - 8)
                            : Math.Min(_winW - tipW - 4, anchorWinX + halfBar + 8);
                        targetY = Math.Max(4, Math.Min(_winH - tipH - 4, anchorWinY - tipH / 2.0));
                    }
                    else
                    {
                        double halfVert = (_baseSize * activeSlot.CurrentScale) / 2.0 + (_pillBackdrop.Visibility == Visibility.Visible ? 6 : 2)
                            + (_refHeight > 0 ? (_refHeight + Math.Max(0, _refGap)) : 0);
                        targetX = Math.Max(4, Math.Min(_winW - tipW - 4, anchorWinX - tipW / 2.0));
                        targetY = Math.Max(2, Math.Min(_winH - tipH - 2, anchorWinY + halfVert + 6));
                    }
                    if (!_tooltipPositioned)
                    {
                        _tooltipLiveX = targetX;
                        _tooltipLiveY = targetY;
                        _tooltipPositioned = true;
                    }
                    else
                    {
                        double tipAlpha = 1.0 - Math.Exp(-34.0 * dt);
                        _tooltipLiveX += (targetX - _tooltipLiveX) * tipAlpha;
                        _tooltipLiveY += (targetY - _tooltipLiveY) * tipAlpha;
                    }
                    _tooltipTranslate.X = _tooltipLiveX;
                    _tooltipTranslate.Y = _tooltipLiveY;
                }
            }
            else if (_hoveredIndex != -1)
            {
                _hoveredIndex = -1;
                _tooltipPositioned = false;
                _tooltipContainer.Visibility = Visibility.Collapsed;
            }

            if (!_mouseInside && !anyMoving)
            {
                CompositionTarget.Rendering -= OnAnimationFrame;
                _isRenderingHooked = false;
                _frameClock.Stop();
            }
        }

        private void LoadEntryIconAsync(NativeEntry entry, Image target, Image shadowTarget, Image refTarget)
        {
            int targetPx = IconService.ComputeTargetIconPixelSize(_baseSize, _dpiX);
            BitmapSource cached;
            if (!entry.IsRecycleBin && IconService.TryGetCachedShellClsidIcon(entry.ShellPath, targetPx, out cached))
            {
                target.Source = cached;
                if (shadowTarget != null) shadowTarget.Source = cached;
                if (refTarget != null) refTarget.Source = cached;
                return;
            }
            if (entry.IsRecycleBin && IconService.TryGetCachedRecycleBinIcon(targetPx, out cached))
            {
                target.Source = cached;
                if (shadowTarget != null) shadowTarget.Source = cached;
                if (refTarget != null) refTarget.Source = cached;
            }

            Task.Run(delegate
            {
                if (entry.IsRecycleBin) return IconService.GetRecycleBinIcon(false, targetPx);
                return IconService.GetShellClsidIcon(entry.ShellPath, entry.FallbackStockIconId, targetPx);
            }).ContinueWith(delegate(Task<BitmapSource> t)
            {
                if (_isClosed) return;
                if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                {
                    BitmapSource bmp = t.Result;
                    Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (_isClosed) return;
                        target.Source = bmp;
                        if (shadowTarget != null) shadowTarget.Source = bmp;
                        if (refTarget != null) refTarget.Source = bmp;
                    }));
                }
            });
        }

        private void RefreshRecycleIcon()
        {
            if (_isClosed || _recycleIconImg == null) return;
            var target = _recycleIconImg;
            var shadowTarget = _recycleShadowImg;
            var refTarget = _recycleRefImg;
            int targetPx = IconService.ComputeTargetIconPixelSize(_baseSize, _dpiX);
            Task.Run(delegate { return IconService.GetRecycleBinIcon(true, targetPx); }).ContinueWith(delegate(Task<BitmapSource> t)
            {
                if (_isClosed) return;
                if (t.Status == TaskStatus.RanToCompletion && t.Result != null)
                {
                    BitmapSource bmp = t.Result;
                    Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (_isClosed) return;
                        target.Source = bmp;
                        if (shadowTarget != null) shadowTarget.Source = bmp;
                        if (refTarget != null) refTarget.Source = bmp;
                    }));
                }
            });
        }

        private static void LaunchEntry(NativeEntry entry)
        {
            try
            {
                string fileName, arguments;
                WinRustCompat.ResolveNativeShellEntryCommand(
                    entry.Id,
                    entry.LaunchTarget,
                    entry.LaunchArgs,
                    WinRustCompat.TryFindWinRustExplorerPath(),
                    out fileName,
                    out arguments);

                DetachedProcessLauncher.Launch(fileName, arguments);
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("TopSystemBarWindow.LaunchEntry", diagEx);
                try
                {
                    if (!string.IsNullOrEmpty(entry.LaunchTarget))
                    {
                        DetachedProcessLauncher.Launch(entry.LaunchTarget, entry.LaunchArgs ?? "");
                    }
                }
                catch (Exception fbEx) { DiagLog.Swallow("TopSystemBarWindow.LaunchEntry.Fallback", fbEx); }
            }
        }

        private ContextMenu BuildCapsuleMenu(TopSystemBarConfig cfg)
        {
            var cm = new ContextMenu();

            bool isVert = string.Equals(cfg.Orientation, "vertical", StringComparison.OrdinalIgnoreCase);
            var miOrient = new MenuItem { Header = isVert ? "↔ 切换为横向排列" : "↕ 切换为竖向排列" };
            miOrient.Click += delegate
            {
                cfg.Orientation = isVert ? "horizontal" : "vertical";
                _engine.SaveConfig();
                RebuildVisual();
                if (_onConfigChanged != null) _onConfigChanged();
            };
            cm.Items.Add(miOrient);

            if (Math.Abs(cfg.TiltAngleDeg) > 0.1)
            {
                var miFlat = new MenuItem { Header = "↺ 恢复水平角度 (0°)" };
                miFlat.Click += delegate
                {
                    cfg.TiltAngleDeg = 0.0;
                    _engine.SaveConfig();
                    RebuildVisual();
                    if (_onConfigChanged != null) _onConfigChanged();
                };
                cm.Items.Add(miFlat);
            }

            var miHide = new MenuItem { Header = cfg.HideNativeSystemIcons ? "✓ 自动隐藏桌面重复大图标" : "隐藏桌面重复大图标" };
            miHide.Click += delegate
            {
                cfg.HideNativeSystemIcons = !cfg.HideNativeSystemIcons;
                _engine.SaveConfig();
                if (_onConfigChanged != null) _onConfigChanged();
            };
            cm.Items.Add(miHide);

            cm.Items.Add(new Separator());

            var miEmpty = new MenuItem { Header = "🗑 清空回收站" };
            miEmpty.Click += delegate
            {
                Win32Desktop.EmptyRecycleBinInteractive();
                RefreshRecycleIcon();
            };
            cm.Items.Add(miEmpty);

            var miHome = new MenuItem { Header = "🎯 一键归位顶部居中（自动避让灵动岛）" };
            miHome.Click += delegate
            {
                cfg.Orientation = "horizontal";
                cfg.TiltAngleDeg = 0.0;
                cfg.HorizontalOffsetPx = 0;
                cfg.TopMarginPx = 14;
                _engine.SaveConfig();
                RebuildVisual();
                if (_onConfigChanged != null) _onConfigChanged();
            };
            cm.Items.Add(miHome);

            var miSettings = new MenuItem { Header = "⚙ 顶部系统条与任务栏美化设置" };
            miSettings.Click += delegate
            {
                if (_onOpenSettings != null) _onOpenSettings();
            };
            cm.Items.Add(miSettings);

            var miClose = new MenuItem { Header = "✕ 关闭顶部系统悬浮条（还原桌面图标）" };
            miClose.Click += delegate
            {
                cfg.Enabled = false;
                _engine.SaveConfig();
                if (_onConfigChanged != null) _onConfigChanged();
            };
            cm.Items.Add(miClose);

            return cm;
        }
    }
}