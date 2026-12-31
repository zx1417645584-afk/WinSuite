using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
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
using System.Windows.Threading;

namespace DeskPilot
{
    public partial class DockBarWindow : Window
    {
        private void ToUnrotatedBarPoint(double winX, double winY, out double barX, out double barY)
        {
            if (Math.Abs(_tiltDeg) < 0.05) { barX = winX; barY = winY; return; }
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
            if (Math.Abs(_tiltDeg) < 0.05) { winX = barX; winY = barY; return; }
            double rad = _tiltDeg * Math.PI / 180.0;
            double cos = Math.Cos(rad);
            double sin = Math.Sin(rad);
            double dx = barX - _rotCenterX;
            double dy = barY - _rotCenterY;
            winX = _rotCenterX + dx * cos - dy * sin;
            winY = _rotCenterY + dx * sin + dy * cos;
        }

        internal static bool ShouldPauseHoverForBottomTaskbar(
            bool isVertical, int bottomMarginPx, bool autoHideEnabled,
            int cursorX, int cursorY, int screenLeft, int screenRight, int screenBottom,
            int trayTop, int trayBottom, bool trayVisible)
        {
            if (isVertical || bottomMarginPx >= 16 || !autoHideEnabled) return false;
            bool slidOut = trayVisible && trayBottom >= screenBottom - 2 && trayTop > 0 && trayTop <= screenBottom - 16;
            bool atBottomEdge = cursorX >= screenLeft && cursorX <= screenRight && cursorY >= screenBottom - 2 && cursorY <= screenBottom + 1;
            return slidOut || atBottomEdge;
        }

        private bool ShouldYieldToAutoHideTaskbar(POINT cursorPt, out IntPtr trayHwnd, out bool taskbarSlidOut, out bool autoHideBottomConflict)
        {
            trayHwnd = FindWindowW("Shell_TrayWnd", null);
            taskbarSlidOut = false;
            autoHideBottomConflict = false;

            var dockCfg = _engine.Config.Dock;
            if (_isVertical || dockCfg == null || dockCfg.BottomMarginPx >= 16)
                return false;

            var tbCfg = _engine.Config.TaskbarBeauty;
            bool autoHide = tbCfg != null && tbCfg.Enabled && tbCfg.AutoHideTaskbar;
            if (!autoHide)
            {
                long nowTicks = Stopwatch.GetTimestamp();
                if (_lastAutoHideProbeTicks == 0 || (nowTicks - _lastAutoHideProbeTicks) * 1000L >= Stopwatch.Frequency * 1500L)
                {
                    _cachedSysAutoHide = TaskbarBeautifier.GetSystemTaskbarAutoHide();
                    _lastAutoHideProbeTicks = nowTicks;
                }
                autoHide = _cachedSysAutoHide;
            }
            if (!autoHide) return false;

            autoHideBottomConflict = true;
            var scr = NativeDisplayHelper.GetPrimaryScreenBounds();
            int trayTop = scr.Bottom;
            int trayBottom = scr.Bottom;
            bool trayVis = trayHwnd != IntPtr.Zero && IsWindowVisible(trayHwnd);
            if (trayVis)
            {
                RECT tr;
                if (GetWindowRect(trayHwnd, out tr))
                {
                    trayTop = tr.Top;
                    trayBottom = tr.Bottom;
                    if (tr.Bottom >= scr.Bottom - 2 && tr.Top > scr.Top + scr.Height / 2 && tr.Top <= scr.Bottom - 16)
                        taskbarSlidOut = true;
                }
            }

            return ShouldPauseHoverForBottomTaskbar(
                _isVertical, dockCfg.BottomMarginPx, autoHide,
                cursorPt.X, cursorPt.Y, scr.Left, scr.Right, scr.Bottom,
                trayTop, trayBottom, trayVis);
        }

        private static void EnsureBelowTrayInTopmostMode(IntPtr dockHwnd, IntPtr trayHwnd)
        {
            if (dockHwnd == IntPtr.Zero || trayHwnd == IntPtr.Zero) return;
            IntPtr prev = GetWindow(dockHwnd, GW_HWNDPREV);
            for (int i = 0; i < 32 && prev != IntPtr.Zero; i++)
            {
                if (prev == trayHwnd) return;
                prev = GetWindow(prev, GW_HWNDPREV);
            }
            SetWindowPos(dockHwnd, trayHwnd, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }

        private bool CheckAndApplyAutoHideTaskbarYield(POINT cursorPt)
        {
            IntPtr trayHwnd;
            bool slidOut, conflict;
            bool yield = ShouldYieldToAutoHideTaskbar(cursorPt, out trayHwnd, out slidOut, out conflict);
            var dockCfg = _engine.Config.Dock;
            string mode = (dockCfg != null && !string.IsNullOrEmpty(dockCfg.LayerMode)) ? dockCfg.LayerMode : "desktop";
            if (mode == "topmost" && (slidOut || conflict) && trayHwnd != IntPtr.Zero && _registeredHwnd != IntPtr.Zero)
            {
                EnsureBelowTrayInTopmostMode(_registeredHwnd, trayHwnd);
            }
            return yield;
        }

        private void OnDockMouseEnter(object sender, MouseEventArgs e)
        {
            POINT curPt;
            if (GetCursorPos(out curPt) && CheckAndApplyAutoHideTaskbarYield(curPt))
            {
                _mouseInside = false;
                _hasSmoothMouse = false;
                _hoveredIndex = -1;
                _tooltipPositioned = false;
                _tooltipContainer.Visibility = Visibility.Collapsed;
                EnsureRenderingHooked();
                return;
            }
            Point p = e.GetPosition(_rootCanvas);
            double bx, by;
            ToUnrotatedBarPoint(p.X, p.Y, out bx, out by);
            _mouseInside = true;
            _mouseAxis = _isVertical ? by : bx;
            if (!_hasSmoothMouse) { _smoothMouseAxis = _mouseAxis; _hasSmoothMouse = true; }
            SharedWallpaperTextureHub.NotifyInteractionBurst();
            EnsureRenderingHooked();
        }

        private void OnDockMouseMove(object sender, MouseEventArgs e)
        {
            POINT curPt;
            if (GetCursorPos(out curPt) && CheckAndApplyAutoHideTaskbarYield(curPt))
            {
                _mouseInside = false;
                _hasSmoothMouse = false;
                _hoveredIndex = -1;
                _tooltipPositioned = false;
                _tooltipContainer.Visibility = Visibility.Collapsed;
                EnsureRenderingHooked();
                return;
            }
            Point p = e.GetPosition(_rootCanvas);
            double bx, by;
            ToUnrotatedBarPoint(p.X, p.Y, out bx, out by);
            _mouseInside = true;
            _mouseAxis = _isVertical ? by : bx;
            if (!_hasSmoothMouse) { _smoothMouseAxis = _mouseAxis; _hasSmoothMouse = true; }
            SharedWallpaperTextureHub.NotifyInteractionBurst();
            EnsureRenderingHooked();
        }

        private void OnDockMouseLeave(object sender, MouseEventArgs e)
        {
            UpdateMouseStateFromHardwareCursor();
            EnsureRenderingHooked();
        }

        private void UpdateMouseStateFromHardwareCursor()
        {
            POINT pt;
            if (!GetCursorPos(out pt)) return;
            bool inside = false;
            double bx = 0, by = 0;
            bool yieldToTaskbar = CheckAndApplyAutoHideTaskbarYield(pt);

            // Stop 60-165Hz hover animation immediately whenever Dock is hidden (fullscreen/smart-hide), occluded by an app window, or yielding to bottom auto-hide taskbar!
            if (!yieldToTaskbar && IsVisible && Visibility == Visibility.Visible && Win32Desktop.IsPointOnWindowOrDesktop(pt.X, pt.Y, _registeredHwnd))
            {
                double winX = (pt.X / _dpiX) - Left;
                double winY = (pt.Y / _dpiY) - Top;
                ToUnrotatedBarPoint(winX, winY, out bx, out by);

                if (_isVertical)
                {
                    double activeH = _lastLiveTotalSpan > 0 ? (_lastLiveTotalSpan + 36) : _winH;
                    double minY = Math.Max(0, (_winH - activeH) / 2.0);
                    double maxY = Math.Min(_winH, minY + activeH);
                    double minX = _baselineX - _baseSize * 1.15 - 16;
                    double maxX = _baselineX + _baseSize * 1.15 + 16;
                    inside = bx >= minX && bx <= maxX && by >= minY && by <= maxY;
                }
                else
                {
                    double activeW = _lastLiveTotalSpan > 0 ? (_lastLiveTotalSpan + 36) : _winW;
                    double minX = Math.Max(0, (_winW - activeW) / 2.0);
                    double maxX = Math.Min(_winW, minX + activeW);
                    double minY = Math.Max(0, _baselineY - _baseSize * 1.85 - 24);
                    double maxY = _baselineY + (_refHeight > 0 ? (_refHeight + Math.Max(0, _refGap)) : 0) + 18;
                    inside = bx >= minX && bx <= maxX && by >= minY && by <= maxY;
                }
            }

            if (inside)
            {
                _mouseInside = true;
                _mouseAxis = _isVertical ? by : bx;
                if (!_hasSmoothMouse) { _smoothMouseAxis = _mouseAxis; _hasSmoothMouse = true; }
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

            // Continuously track live hardware cursor on every VSync tick -> zero MouseLeave gaps on fast sweeps!
            UpdateMouseStateFromHardwareCursor();

            var cfg = _engine.Config.Dock ?? new DockBarConfig();
            string effect = string.IsNullOrEmpty(cfg.HoverEffect) ? "magnify" : cfg.HoverEffect;
            double maxScale = Math.Max(1.0, Math.Min(1.80, cfg.HoverScale));
            double influencePx = Math.Max(_baseSize, (_baseSize + _iconGap) * Math.Max(1.0, Math.Min(4.5, cfg.HoverRadius)));
            double maxLift = Math.Max(0, Math.Min(26, cfg.HoverLiftPx));
            double speed = Math.Max(0.08, Math.Min(0.55, cfg.AnimationSpeed > 0.01 ? cfg.AnimationSpeed : 0.26));
            double baseShadowOpacity = Math.Max(0.0, Math.Min(1.0, cfg.IconShadowOpacity));

            // Frame-rate independent exponential damping (identical fluid curve across 60Hz/120Hz/144Hz/165Hz!)
            double lambda = -Math.Log(1.0 - speed) * 60.0;
            double alpha = 1.0 - Math.Exp(-lambda * dt);

            if (_mouseInside)
            {
                double cursorAlpha = 1.0 - Math.Exp(-42.0 * dt);
                _smoothMouseAxis += (_mouseAxis - _smoothMouseAxis) * cursorAlpha;
                if (Math.Abs(_mouseAxis - _smoothMouseAxis) < 0.35) _smoothMouseAxis = _mouseAxis;
            }
            double waveMouseAxis = _mouseInside ? _smoothMouseAxis : _mouseAxis;

            bool anyMoving = false;
            int closestIdx = -1;
            double closestDist = double.MaxValue;

            for (int i = 0; i < _slots.Count; i++)
            {
                var sl = _slots[i];
                if (sl.IsSeparator) continue;

                double liveCenterAxis = _isVertical ? sl.LiveCenterY : sl.LiveCenterX;
                double restCenterAxis = _isVertical ? sl.RestCenterY : sl.RestCenterX;
                double hitDist = Math.Abs(_mouseAxis - liveCenterAxis);
                if (_mouseInside && hitDist < closestDist)
                {
                    closestDist = hitDist;
                    closestIdx = i;
                }

                if (_mouseInside && effect != "none")
                {
                    double dist = Math.Abs(waveMouseAxis - restCenterAxis);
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

                // Glow mode: ONLY write DropShadowEffect when glow state actually transitions (0 shader invalidations/frame!)
                if (sl.MainShadow != null)
                {
                    bool wantGlow = _mouseInside && effect == "glow" && hitDist < (_baseSize * 0.65);
                    if (wantGlow != sl.LastGlowActive)
                    {
                        sl.LastGlowActive = wantGlow;
                        if (wantGlow)
                        {
                            sl.MainShadow.Color = Color.FromRgb(125, 211, 252);
                            sl.MainShadow.BlurRadius = 18;
                            sl.MainShadow.ShadowDepth = 0;
                            sl.MainShadow.Opacity = 0.95;
                        }
                        else
                        {
                            sl.MainShadow.Color = Colors.Black;
                            sl.MainShadow.BlurRadius = 6;
                            sl.MainShadow.ShadowDepth = 2;
                            sl.MainShadow.Opacity = baseShadowOpacity * 0.75;
                        }
                    }
                }
            }

            // Re-layout all slots purely via GPU transforms!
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

            // Update floating tooltip bubble above hovered icon (zero UpdateLayout stalls!)
            if (_mouseInside && cfg.ShowTooltip && closestIdx >= 0 && closestDist < (_baseSize * _slots[closestIdx].CurrentScale * 0.72))
            {
                var activeSlot = _slots[closestIdx];
                if (_hoveredIndex != closestIdx)
                {
                    _hoveredIndex = closestIdx;
                    string lbl = activeSlot.Config.Label ?? "";
                    _tooltipText.Text = lbl;
                    if (string.IsNullOrEmpty(lbl))
                    {
                        _tooltipContainer.Visibility = Visibility.Collapsed;
                        _tooltipPositioned = false;
                    }
                    else
                    {
                        _tooltipContainer.Visibility = Visibility.Visible;
                        _tooltipContainer.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
                        _tooltipW = _tooltipContainer.DesiredSize.Width;
                        _tooltipH = _tooltipContainer.DesiredSize.Height;
                    }
                }
                if (_tooltipContainer.Visibility == Visibility.Visible)
                {
                    double tipW = _tooltipW > 0 ? _tooltipW : _tooltipContainer.ActualWidth;
                    double tipH = _tooltipH > 0 ? _tooltipH : _tooltipContainer.ActualHeight;
                    double barAnchorX, barAnchorY;
                    bool placeLeft = _isVertical && cfg.HorizontalOffsetPx > 0;
                    if (_isVertical)
                    {
                        double halfW = _baseSize * activeSlot.CurrentScale * 0.5;
                        barAnchorX = placeLeft
                            ? (activeSlot.LiveCenterX - halfW - 12 - tipW)
                            : (activeSlot.LiveCenterX + halfW + 12);
                        barAnchorY = activeSlot.LiveCenterY;
                    }
                    else
                    {
                        barAnchorX = activeSlot.LiveCenterX;
                        barAnchorY = _baselineY - (_baseSize * activeSlot.CurrentScale) - activeSlot.CurrentLift - 8;
                    }
                    double winAnchorX, winAnchorY;
                    ToRotatedWindowPoint(barAnchorX, barAnchorY, out winAnchorX, out winAnchorY);
                    double targetX = _isVertical
                        ? Math.Max(4, Math.Min(_winW - tipW - 4, winAnchorX))
                        : Math.Max(4, Math.Min(_winW - tipW - 4, winAnchorX - tipW / 2.0));
                    double targetY = _isVertical
                        ? Math.Max(4, Math.Min(_winH - tipH - 4, winAnchorY - tipH / 2.0))
                        : Math.Max(2, Math.Min(_winH - tipH - 2, winAnchorY - tipH));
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

            // Unhook rendering completely when mouse left and every icon settled -> 0% idle CPU/GPU!
            if (!_mouseInside && !anyMoving)
            {
                CompositionTarget.Rendering -= OnAnimationFrame;
                _isRenderingHooked = false;
                _frameClock.Stop();
            }
        }

        // --- Item Execution & Context Menu ---

        private void ExecuteDockItem(DockItemConfig item, bool forceNewInstance = false)
        {
            try
            {
                if (item.Kind == "sys")
                {
                    if (item.Target == "launchpad")
                    {
                        Program.TriggerLaunchpadNow();
                        return;
                    }
                    if (item.Target == "control_center")
                    {
                        Program.TriggerControlCenterNow(Left + Width, Top);
                        return;
                    }
                    if (item.Target == "start")
                    {
                        SendAtomicKeyChord(new ushort[] { VK_LWIN });
                        return;
                    }
                    if (item.Target == "showdesktop")
                    {
                        // Prefer native Shell COM ToggleDesktop (zero synthetic keystrokes!)
                        try
                        {
                            Type shellType = Type.GetTypeFromProgID("Shell.Application");
                            if (shellType != null)
                            {
                                object sh = Activator.CreateInstance(shellType);
                                try { shellType.InvokeMember("ToggleDesktop", System.Reflection.BindingFlags.InvokeMethod, null, sh, null); return; }
                                finally { Marshal.FinalReleaseComObject(sh); }
                            }
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("DockBarWindow.ExecuteDockItem", diagEx); }
                        SendAtomicKeyChord(new ushort[] { VK_LWIN, VK_D });
                        return;
                    }
                    if (item.Target == "toggleicons")
                    {
                        Win32Desktop.ToggleDesktopIconsVisibility();
                        if (_onSyncZoneFrames != null) _onSyncZoneFrames();
                        return;
                    }
                    if (item.Target == "taskview")
                    {
                        SendAtomicKeyChord(new ushort[] { VK_LWIN, VK_TAB });
                        return;
                    }
                    if (item.Target == "recycle")
                    {
                        string fn, args;
                        WinRustCompat.ResolveRecycleBinCommand(WinRustCompat.TryFindWinRustExplorerPath(), out fn, out args);
                        DetachedProcessLauncher.Launch(fn, args);
                        return;
                    }
                    if (item.Target == "thispc")
                    {
                        string fn, args;
                        WinRustCompat.ResolveThisPcCommand(WinRustCompat.TryFindWinRustExplorerPath(), out fn, out args);
                        DetachedProcessLauncher.Launch(fn, args);
                        return;
                    }
                    if (item.Target == "screenshot")
                    {
                        try
                        {
                            DetachedProcessLauncher.Launch("ms-screenclip:");
                            return;
                        }
                        catch (Exception diagEx) { DiagLog.Swallow("DockBarWindow.ExecuteDockItem", diagEx); }
                        SendAtomicKeyChord(new ushort[] { VK_LWIN, VK_SHIFT, VK_S });
                        return;
                    }
                    if (item.Target == "settings")
                    {
                        string fn, args;
                        WinRustCompat.ResolveSettingsCommand(WinRustCompat.TryFindWinRustSettingsPath(), out fn, out args);
                        DetachedProcessLauncher.Launch(fn, args);
                        return;
                    }
                    if (item.Target == "taskmgr")
                    {
                        DetachedProcessLauncher.Launch("taskmgr.exe");
                        return;
                    }
                    if (item.Target == "run")
                    {
                        SendAtomicKeyChord(new ushort[] { VK_LWIN, VK_R });
                        return;
                    }
                    if (item.Target == "clipboard")
                    {
                        SendAtomicKeyChord(new ushort[] { VK_LWIN, VK_V });
                        return;
                    }
                    if (item.Target == "lock")
                    {
                        LockWorkStation();
                        return;
                    }
                    if (item.Target == "power")
                    {
                        ShowPowerPopupMenu();
                        return;
                    }
                    if (item.Target == "deskpilot")
                    {
                        if (_onOpenSettings != null) _onOpenSettings();
                        return;
                    }
                }
                else if (!string.IsNullOrEmpty(item.Target))
                {
                    var dockCfg = _engine != null && _engine.Config != null ? _engine.Config.Dock : null;
                    bool forceNew = forceNewInstance || (Keyboard.Modifiers & ModifierKeys.Shift) == ModifierKeys.Shift;
                    bool shouldReuse = !forceNew && (dockCfg == null || dockCfg.ActivateRunningWindow);
                    if (shouldReuse)
                    {
                        DockActivateResult res = RunningAppLinker.TryActivateOrToggleRunningAppDetailed(item.Target);
                        if (res == DockActivateResult.ActivatedOrToggled)
                        {
                            RefreshRunningIndicators();
                            return;
                        }
                        if (res == DockActivateResult.RunningInTrayBlockedDuplicate)
                        {
                            // Tray-resident app (e.g. WeChat/QQ/Steam) is already running in tray without a restorable HWND:
                            // do NOT spawn a duplicate login window on plain left-click (use Shift+Click / Middle-click to force new).
                            RefreshRunningIndicators();
                            return;
                        }
                    }
                    DetachedProcessLauncher.Launch(item.Target, item.Arguments);
                }
            }
            catch (Exception ex)
            {
                MessageBox.Show("无法启动「" + item.Label + "」：\n" + ex.Message, "DeskPilot Dock", MessageBoxButton.OK, MessageBoxImage.Warning);
            }
        }

        /// <summary>
        /// Atomic single-syscall keyboard chord injection via SendInput (presses + releases all keys together so Win key can NEVER stick!).
        /// </summary>
        private static void SendAtomicKeyChord(ushort[] keys)
        {
            if (keys == null || keys.Length == 0) return;
            var inputs = new INPUT[keys.Length * 2];
            int idx = 0;
            for (int i = 0; i < keys.Length; i++)
            {
                inputs[idx++] = new INPUT
                {
                    type = INPUT_KEYBOARD,
                    u = new INPUTUNION { ki = new KEYBDINPUT { wVk = keys[i], dwFlags = 0 } }
                };
            }
            for (int i = keys.Length - 1; i >= 0; i--)
            {
                inputs[idx++] = new INPUT
                {
                    type = INPUT_KEYBOARD,
                    u = new INPUTUNION { ki = new KEYBDINPUT { wVk = keys[i], dwFlags = KEYEVENTF_KEYUP } }
                };
            }
            SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT)));
        }

        private void ShowPowerPopupMenu()
        {
            var cm = new ContextMenu
            {
                PlacementTarget = this,
                Placement = System.Windows.Controls.Primitives.PlacementMode.MousePoint
            };
            var mLock = new MenuItem { Header = "🔒 锁定屏幕" };
            mLock.Click += delegate { LockWorkStation(); };
            cm.Items.Add(mLock);

            var mSleep = new MenuItem { Header = "🌙 睡眠" };
            mSleep.Click += delegate { NativeDisplayHelper.SuspendComputer(); };
            cm.Items.Add(mSleep);

            cm.Items.Add(new Separator());

            var mReboot = new MenuItem { Header = "🔄 重启电脑..." };
            mReboot.Click += delegate
            {
                if (MessageBox.Show("确定要立即重启电脑吗？", "电源确认", MessageBoxButton.YesNo, MessageBoxImage.Question) == MessageBoxResult.Yes)
                    Process.Start(new ProcessStartInfo("shutdown", "/r /t 0") { CreateNoWindow = true, UseShellExecute = false });
            };
            cm.Items.Add(mReboot);

            var mShutdown = new MenuItem { Header = "⏻ 关闭电脑..." };
            mShutdown.Click += delegate
            {
                if (MessageBox.Show("确定要立即关闭电脑吗？", "电源确认", MessageBoxButton.YesNo, MessageBoxImage.Warning) == MessageBoxResult.Yes)
                    Process.Start(new ProcessStartInfo("shutdown", "/s /t 0") { CreateNoWindow = true, UseShellExecute = false });
            };
            cm.Items.Add(mShutdown);

            cm.IsOpen = true;
        }

        private void ShowSlotContextMenu(DockItemConfig item, int index, FrameworkElement targetEl)
        {
            var cm = new ContextMenu();

            var openMi = new MenuItem { Header = "打开 / 唤起 " + item.Label };
            openMi.Click += delegate { ExecuteDockItem(item, false); };
            cm.Items.Add(openMi);

            if (item.Kind == "app" && !string.IsNullOrEmpty(item.Target))
            {
                string exeName = RunningAppLinker.ResolveExecutableName(item.Target);
                bool isTrayReuse = RunningAppLinker.ClassifyAppPolicy(exeName) == AppInstancePolicy.SingleInstanceTrayReuse;
                var newInstMi = new MenuItem
                {
                    Header = isTrayReuse ? "✨ 多开新实例 (Shift+点击)" : "✨ 打开新窗口 (Shift+点击)"
                };
                newInstMi.Click += delegate { ExecuteDockItem(item, true); };
                cm.Items.Add(newInstMi);
            }

            if (item.Kind == "sys" && item.Target == "recycle")
            {
                var emptyMi = new MenuItem { Header = "🗑 清空回收站" };
                emptyMi.Click += delegate
                {
                    SHEmptyRecycleBinW(IntPtr.Zero, null, 0);
                    int targetPx = IconService.ComputeTargetIconPixelSize(_baseSize, _dpiX);
                    Task.Run(delegate
                    {
                        IconService.GetRecycleBinIcon(true, targetPx);
                        Dispatcher.BeginInvoke(new Action(RebuildDock));
                    });
                };
                cm.Items.Add(emptyMi);
            }
            else if (item.Kind == "app" && !string.IsNullOrEmpty(item.Target))
            {
                var locMi = new MenuItem { Header = "📂 打开所在文件夹" };
                locMi.Click += delegate { Win32Desktop.RevealInExplorer(item.Target); };
                cm.Items.Add(locMi);
            }

            cm.Items.Add(new Separator());

            var leftMi = new MenuItem { Header = "← 左移一位", IsEnabled = index > 0 };
            leftMi.Click += delegate { MoveItem(index, -1); };
            cm.Items.Add(leftMi);

            var rightMi = new MenuItem { Header = "→ 右移一位", IsEnabled = index < _engine.Config.Dock.Items.Count - 1 };
            rightMi.Click += delegate { MoveItem(index, 1); };
            cm.Items.Add(rightMi);

            var removeMi = new MenuItem { Header = "✕ 从 Dock 移除" };
            removeMi.Click += delegate
            {
                var cfgDock = _engine.Config.Dock;
                if (item.Kind == "sys" && string.Equals(item.Target, "launchpad", StringComparison.OrdinalIgnoreCase))
                {
                    cfgDock.ShowLaunchpadButton = false;
                    cfgDock.Items.RemoveAll(x => x != null && x.Kind == "sys" && string.Equals(x.Target, "launchpad", StringComparison.OrdinalIgnoreCase));
                }
                else if (item.Kind == "sys" && string.Equals(item.Target, "control_center", StringComparison.OrdinalIgnoreCase))
                {
                    cfgDock.ShowControlCenterButton = false;
                    cfgDock.Items.RemoveAll(x => x != null && x.Kind == "sys" && string.Equals(x.Target, "control_center", StringComparison.OrdinalIgnoreCase));
                }
                else
                {
                    int cfgIdx = cfgDock.Items.IndexOf(item);
                    if (cfgIdx < 0 && index >= 0 && index < cfgDock.Items.Count) cfgIdx = index;
                    if (cfgIdx >= 0 && cfgIdx < cfgDock.Items.Count) cfgDock.Items.RemoveAt(cfgIdx);
                }
                _engine.SaveConfig();
                RebuildDock();
                if (_onConfigChanged != null) _onConfigChanged();
            };
            cm.Items.Add(removeMi);

            cm.Items.Add(new Separator());
            var setMi = new MenuItem { Header = "⚙ Dock 与任务栏美化设置" };
            setMi.Click += delegate { if (_onOpenSettings != null) _onOpenSettings(); };
            cm.Items.Add(setMi);

            targetEl.ContextMenu = cm;
            cm.IsOpen = true;
        }

        private void MoveItem(int index, int delta)
        {
            var items = _engine.Config.Dock.Items;
            int next = index + delta;
            if (next < 0 || next >= items.Count) return;
            var tmp = items[index];
            items[index] = items[next];
            items[next] = tmp;
            _engine.SaveConfig();
            RebuildDock();
            if (_onConfigChanged != null) _onConfigChanged();
        }

        // --- Drag & Drop Pinning ---

        private void OnDockDragOver(object sender, DragEventArgs e)
        {
            if (e.Data.GetDataPresent(DataFormats.FileDrop))
                e.Effects = DragDropEffects.Copy;
            else
                e.Effects = DragDropEffects.None;
            e.Handled = true;
        }

        private void OnDockDrop(object sender, DragEventArgs e)
        {
            if (!e.Data.GetDataPresent(DataFormats.FileDrop)) return;
            string[] files = e.Data.GetData(DataFormats.FileDrop) as string[];
            if (files == null || files.Length == 0) return;

            bool changed = false;
            foreach (string f in files)
            {
                if (string.IsNullOrEmpty(f)) continue;
                string shellDisp = (!Directory.Exists(f) && (f.EndsWith(".lnk", StringComparison.OrdinalIgnoreCase) || f.EndsWith(".url", StringComparison.OrdinalIgnoreCase)))
                    ? Win32Desktop.GetShellDisplayName(f)
                    : "";
                string label = !string.IsNullOrEmpty(shellDisp)
                    ? shellDisp
                    : (Directory.Exists(f) ? System.IO.Path.GetFileName(f.TrimEnd('\\')) : System.IO.Path.GetFileNameWithoutExtension(f));
                if (string.IsNullOrEmpty(label)) label = f;

                int insertAt = _engine.Config.Dock.Items.Count;
                for (int i = _engine.Config.Dock.Items.Count - 1; i >= 0; i--)
                {
                    if (_engine.Config.Dock.Items[i].Kind == "sys" &&
                        (_engine.Config.Dock.Items[i].Target == "power" || _engine.Config.Dock.Items[i].Target == "deskpilot"))
                    {
                        insertAt = i;
                    }
                    else break;
                }

                _engine.Config.Dock.Items.Insert(insertAt, new DockItemConfig
                {
                    Id = Guid.NewGuid().ToString("N").Substring(0, 8),
                    Kind = "app",
                    Target = f,
                    Label = label
                });
                changed = true;
            }

            if (changed)
            {
                _engine.SaveConfig();
                RebuildDock();
                if (_onConfigChanged != null) _onConfigChanged();
            }
        }

        private void OnDockClosed(object sender, EventArgs e)
        {
            _isClosed = true;
            _frameClock.Stop();
            ReleaseDockGpuSubscription();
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
            }
        }
    }
}
