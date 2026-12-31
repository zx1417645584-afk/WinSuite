using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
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
using System.Windows.Media.Effects;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;
using Brush = System.Windows.Media.Brush;
using Brushes = System.Windows.Media.Brushes;
using Color = System.Windows.Media.Color;
using FontFamily = System.Windows.Media.FontFamily;
using Point = System.Windows.Point;
using Rectangle = System.Windows.Shapes.Rectangle;


namespace DeskPilot
{
    public partial class ScreenshotTranslatePopupWindow
    {
        // =========================================================================
        // Layout & Pinned Mode Positioning
        // =========================================================================

        private void ReflowLayout()
        {
            if (_isOverlayMode) UpdateOverlayLayout();
            else LayoutPinnedWindow();
        }

        private Rect GetCurrentMonitorBoundsDip()
        {
            try
            {
                var wa = NativeDisplayHelper.GetMonitorWorkAreaForRect(
                    _captureRectPx.Left, _captureRectPx.Top, _captureRectPx.Right, _captureRectPx.Bottom);
                if (_isOverlayMode)
                {
                    double cw = _canvas.ActualWidth > 1 ? _canvas.ActualWidth : Width;
                    double ch = _canvas.ActualHeight > 1 ? _canvas.ActualHeight : Height;
                    double sx = cw / Math.Max(1.0, (double)_virtRectPx.Width);
                    double sy = ch / Math.Max(1.0, (double)_virtRectPx.Height);
                    return new Rect(
                        (wa.Left - _virtRectPx.Left) * sx,
                        (wa.Top - _virtRectPx.Top) * sy,
                        wa.Width * sx,
                        wa.Height * sy);
                }
                return new Rect(wa.Left / _dpiX, wa.Top / _dpiY, wa.Width / _dpiX, wa.Height / _dpiY);
            }
            catch
            {
                return new Rect(0, 0, SystemParameters.PrimaryScreenWidth, SystemParameters.PrimaryScreenHeight);
            }
        }

        private double MeasureToolbarWidth()
        {
            _toolbarHost.Measure(new System.Windows.Size(double.PositiveInfinity, ToolbarHeight));
            double w = _toolbarHost.DesiredSize.Width;
            return w > 200 ? w : 690;
        }

        private void UpdateOverlayLayout()
        {
            if (!_isOverlayMode || _canvas == null) return;
            double cw = _canvas.ActualWidth > 1 ? _canvas.ActualWidth : Width;
            double ch = _canvas.ActualHeight > 1 ? _canvas.ActualHeight : Height;

            // Clamp selection within canvas
            _selW = Math.Max(MinSelectionDip, Math.Min(cw, _selW));
            _selH = Math.Max(MinSelectionDip, Math.Min(ch, _selH));
            _selX = Math.Max(0, Math.Min(cw - _selW, _selX));
            _selY = Math.Max(0, Math.Min(ch - _selH, _selY));

            Canvas.SetLeft(_selBox, _selX);
            Canvas.SetTop(_selBox, _selY);
            _selBox.Width = _selW;
            _selBox.Height = _selH;

            // Dim mask cutout matches exact selection rect
            _fullMaskGeo.Rect = new Rect(0, 0, cw, ch);
            _dimMaskPath.Data = new CombinedGeometry(
                GeometryCombineMode.Exclude,
                _fullMaskGeo,
                new RectangleGeometry(new Rect(_selX, _selY, _selW, _selH)));

            // Position 8 circular resize handles on corners & edge midpoints
            double hr = HandleDiameter * 0.5;
            double[] hxs = new[] { _selX, _selX + _selW * 0.5, _selX + _selW, _selX + _selW, _selX + _selW, _selX + _selW * 0.5, _selX, _selX };
            double[] hys = new[] { _selY, _selY, _selY, _selY + _selH * 0.5, _selY + _selH, _selY + _selH, _selY + _selH, _selY + _selH * 0.5 };
            for (int i = 0; i < 8; i++)
            {
                _handles[i].Visibility = Visibility.Visible;
                Canvas.SetLeft(_handles[i], hxs[i] - hr);
                Canvas.SetTop(_handles[i], hys[i] - hr);
            }

            Rect mon = GetCurrentMonitorBoundsDip();

            // Optional side-by-side compare panel
            double groupLeft = _selX;
            double groupRight = _selX + _selW;
            if (_compareEnabled)
            {
                double cmpW = Math.Max(260, Math.Min(420, _selW));
                double cmpH = Math.Max(110, _selH);
                double cmpX = _selX + _selW + 10;
                double cmpY = _selY;
                if (cmpX + cmpW > mon.Right - 8)
                {
                    if (_selX - 10 - cmpW >= mon.Left + 8)
                        cmpX = _selX - 10 - cmpW;
                    else
                        cmpX = Math.Max(mon.Left + 8, mon.Right - cmpW - 8);
                }
                if (cmpY + cmpH > mon.Bottom - ToolbarHeight - 24)
                    cmpH = Math.Max(90, mon.Bottom - ToolbarHeight - 24 - cmpY);

                _comparePanel.Visibility = Visibility.Visible;
                _comparePanel.Width = cmpW;
                _comparePanel.Height = cmpH;
                Canvas.SetLeft(_comparePanel, cmpX);
                Canvas.SetTop(_comparePanel, cmpY);
                groupLeft = Math.Min(groupLeft, cmpX);
                groupRight = Math.Max(groupRight, cmpX + cmpW);
            }
            else
            {
                _comparePanel.Visibility = Visibility.Collapsed;
            }

            // Dark floating toolbar centered below selection (flips above if near monitor bottom)
            double tbW = MeasureToolbarWidth();
            double tbX = (groupLeft + groupRight) * 0.5 - tbW * 0.5;
            tbX = Math.Max(mon.Left + 8, Math.Min(mon.Right - tbW - 8, tbX));

            double tbY = _selY + _selH + ToolbarGap;
            bool tbAbove = false;
            if (tbY + ToolbarHeight > mon.Bottom - 6)
            {
                tbY = _selY - ToolbarGap - ToolbarHeight;
                tbAbove = true;
                if (tbY < mon.Top + 6)
                {
                    tbY = Math.Max(mon.Top + 6, _selY + _selH - ToolbarHeight - 8);
                    tbAbove = false;
                }
            }

            Canvas.SetLeft(_toolbarHost, tbX);
            Canvas.SetTop(_toolbarHost, tbY);

            // Optional AI / Extract Text floating drawer
            if (!string.IsNullOrEmpty(_activeDrawerMode))
            {
                double drW = Math.Max(360, Math.Min(tbW, 600));
                _aiDrawer.Width = drW;
                _aiDrawer.Visibility = Visibility.Visible;
                _aiDrawer.Measure(new System.Windows.Size(drW, 280));
                double drH = Math.Max(108, Math.Min(260, _aiDrawer.DesiredSize.Height));
                double drX = Math.Max(mon.Left + 8, Math.Min(mon.Right - drW - 8, tbX + tbW - drW));
                double drY = tbAbove ? (tbY - 8 - drH) : (tbY + ToolbarHeight + 8);
                if (drY + drH > mon.Bottom - 6) drY = Math.Max(mon.Top + 6, tbY - 8 - drH);
                Canvas.SetLeft(_aiDrawer, drX);
                Canvas.SetTop(_aiDrawer, drY);
            }
            else
            {
                _aiDrawer.Visibility = Visibility.Collapsed;
            }

            // Toast pill centered near top of selection
            if (_toastPill.Visibility == Visibility.Visible)
            {
                _toastPill.Measure(new System.Windows.Size(400, 40));
                double tw = _toastPill.DesiredSize.Width;
                Canvas.SetLeft(_toastPill, Math.Max(mon.Left + 8, _selX + (_selW - tw) * 0.5));
                Canvas.SetTop(_toastPill, Math.Max(mon.Top + 8, _selY - 34));
            }
        }

        private void EnterPinnedMode()
        {
            if (!_isOverlayMode) return;
            double screenSelX = Left + _selX;
            double screenSelY = Top + _selY;

            _isOverlayMode = false;
            _isPinned = true;
            Topmost = true;

            _bgImg.Source = null;
            _bgImg.Visibility = Visibility.Collapsed;
            _dimMaskPath.Visibility = Visibility.Collapsed;
            _fullScreenSource = null;
            DisposeBitmapSafe(ref _fullScreenBitmap);

            // Make empty regions around the box & toolbar 100% click-through to desktop!
            _canvas.Background = null;
            for (int i = 0; i < 8; i++) _handles[i].Visibility = Visibility.Collapsed;
            _selShadow.Opacity = 1.0;

            _selX = screenSelX;
            _selY = screenSelY;

            UpdatePinButtonVisual();
            LayoutPinnedWindow();
            ShowToast("已贴图置顶 · 可自由操作其他窗口");
        }

        private void LayoutPinnedWindow()
        {
            // Keep selection box anchored at its exact screen DIP coordinates while resizing the transparent window around visible pieces!
            double curScreenSelX = _selX;
            double curScreenSelY = _selY;
            if (IsLoaded && !double.IsNaN(Left) && !double.IsNaN(Top) && !double.IsNaN(Canvas.GetLeft(_selBox)))
            {
                curScreenSelX = Left + Canvas.GetLeft(_selBox);
                curScreenSelY = Top + Canvas.GetTop(_selBox);
                _selX = curScreenSelX;
                _selY = curScreenSelY;
            }

            const double pad = 16.0;
            double tbW = MeasureToolbarWidth();
            double cmpW = _compareEnabled ? Math.Max(260, Math.Min(420, _selW)) : 0;
            double cmpGap = _compareEnabled ? 10.0 : 0;
            double topRowW = _selW + cmpGap + cmpW;
            double topRowH = _compareEnabled ? Math.Max(_selH, 120) : _selH;

            double drW = 0, drH = 0, drGap = 0;
            if (!string.IsNullOrEmpty(_activeDrawerMode))
            {
                drW = Math.Max(360, Math.Min(tbW, 600));
                _aiDrawer.Width = drW;
                _aiDrawer.Visibility = Visibility.Visible;
                _aiDrawer.Measure(new System.Windows.Size(drW, 280));
                drH = Math.Max(108, Math.Min(260, _aiDrawer.DesiredSize.Height));
                drGap = 8.0;
            }
            else
            {
                _aiDrawer.Visibility = Visibility.Collapsed;
            }

            double contentW = Math.Max(topRowW, Math.Max(tbW, drW));
            double contentH = topRowH + ToolbarGap + ToolbarHeight + drGap + drH;

            // Compute local offsets (selection box starts at localSelX)
            double localSelX = pad + Math.Max(0, (contentW - topRowW) * 0.5);
            double localSelY = pad;

            double newLeft = curScreenSelX - localSelX;
            double newTop = curScreenSelY - localSelY;
            double newW = contentW + pad * 2;
            double newH = contentH + pad * 2;

            Rect mon = GetCurrentMonitorBoundsDip();
            if (newLeft + newW > mon.Right) newLeft = Math.Max(mon.Left, mon.Right - newW);
            if (newLeft < mon.Left) newLeft = mon.Left;
            if (newTop + newH > mon.Bottom) newTop = Math.Max(mon.Top, mon.Bottom - newH);
            if (newTop < mon.Top) newTop = mon.Top;

            Left = newLeft;
            Top = newTop;
            Width = newW;
            Height = newH;

            Canvas.SetLeft(_selBox, localSelX);
            Canvas.SetTop(_selBox, localSelY);
            _selBox.Width = _selW;
            _selBox.Height = _selH;

            Canvas.SetLeft(_selShadow, localSelX);
            Canvas.SetTop(_selShadow, localSelY);
            _selShadow.Width = _selW;
            _selShadow.Height = _selH;

            if (_compareEnabled)
            {
                _comparePanel.Visibility = Visibility.Visible;
                _comparePanel.Width = cmpW;
                _comparePanel.Height = topRowH;
                Canvas.SetLeft(_comparePanel, localSelX + _selW + cmpGap);
                Canvas.SetTop(_comparePanel, localSelY);
            }
            else
            {
                _comparePanel.Visibility = Visibility.Collapsed;
            }

            double localTbX = pad + (contentW - tbW) * 0.5;
            double localTbY = localSelY + topRowH + ToolbarGap;
            Canvas.SetLeft(_toolbarHost, localTbX);
            Canvas.SetTop(_toolbarHost, localTbY);

            if (!string.IsNullOrEmpty(_activeDrawerMode))
            {
                Canvas.SetLeft(_aiDrawer, localTbX + tbW - drW);
                Canvas.SetTop(_aiDrawer, localTbY + ToolbarHeight + drGap);
            }

            if (_toastPill.Visibility == Visibility.Visible)
            {
                _toastPill.Measure(new System.Windows.Size(400, 40));
                Canvas.SetLeft(_toastPill, localSelX + (_selW - _toastPill.DesiredSize.Width) * 0.5);
                Canvas.SetTop(_toastPill, Math.Max(4, localSelY + 6));
            }
        }

        // =========================================================================
        // Interactive Selection Move / 8-Handle Resize / Re-draw (Overlay Mode)
        // =========================================================================

        private bool IsInsideFloatingUi(DependencyObject src)
        {
            var cur = src;
            while (cur != null)
            {
                if (cur == _toolbarHost || cur == _comparePanel || cur == _aiDrawer) return true;
                cur = VisualTreeHelper.GetParent(cur);
            }
            return false;
        }

        private void OnSelectionBoxMouseDown(object sender, MouseButtonEventArgs e)
        {
            if (!_isOverlayMode)
            {
                if (e.ButtonState == MouseButtonState.Pressed)
                {
                    try { DragMove(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.OnSelectionBoxMouseDown", diagEx); }
                    e.Handled = true;
                }
                return;
            }

            _dragMode = "move";
            _dragStartPt = e.GetPosition(_canvas);
            _dragOrigX = _selX;
            _dragOrigY = _selY;
            _dragOrigW = _selW;
            _dragOrigH = _selH;
            _dragMoved = false;
            _canvas.CaptureMouse();
            e.Handled = true;
        }

        private void OnHandleMouseDown(object sender, MouseButtonEventArgs e)
        {
            if (!_isOverlayMode) return;
            var el = sender as Ellipse;
            if (el == null || el.Tag == null) return;

            _dragMode = el.Tag.ToString();
            _dragStartPt = e.GetPosition(_canvas);
            _dragOrigX = _selX;
            _dragOrigY = _selY;
            _dragOrigW = _selW;
            _dragOrigH = _selH;
            _dragMoved = false;
            _canvas.CaptureMouse();
            e.Handled = true;
        }

        private void OnCanvasMouseDown(object sender, MouseButtonEventArgs e)
        {
            if (!_isOverlayMode) return;
            if (IsInsideFloatingUi(e.OriginalSource as DependencyObject)) return;
            if (e.ClickCount >= 2)
            {
                Close();
                e.Handled = true;
                return;
            }

            // Allow dragging a brand-new selection directly on the frozen screen!
            _dragMode = "new";
            _dragStartPt = e.GetPosition(_canvas);
            _dragOrigX = _selX;
            _dragOrigY = _selY;
            _dragOrigW = _selW;
            _dragOrigH = _selH;
            _dragMoved = false;
            _canvas.CaptureMouse();
            e.Handled = true;
        }

        private void OnCanvasMouseMove(object sender, MouseEventArgs e)
        {
            if (string.IsNullOrEmpty(_dragMode) || !_isOverlayMode) return;
            Point pt = e.GetPosition(_canvas);
            double dx = pt.X - _dragStartPt.X;
            double dy = pt.Y - _dragStartPt.Y;
            if (!_dragMoved && Math.Abs(dx) < 3 && Math.Abs(dy) < 3) return;
            _dragMoved = true;

            double cw = Math.Max(1.0, _canvas.ActualWidth);
            double ch = Math.Max(1.0, _canvas.ActualHeight);

            if (_dragMode == "move")
            {
                _selX = Math.Max(0, Math.Min(cw - _dragOrigW, _dragOrigX + dx));
                _selY = Math.Max(0, Math.Min(ch - _dragOrigH, _dragOrigY + dy));
                _selW = _dragOrigW;
                _selH = _dragOrigH;
            }
            else if (_dragMode == "new")
            {
                double x1 = Math.Max(0, Math.Min(cw, _dragStartPt.X));
                double y1 = Math.Max(0, Math.Min(ch, _dragStartPt.Y));
                double x2 = Math.Max(0, Math.Min(cw, pt.X));
                double y2 = Math.Max(0, Math.Min(ch, pt.Y));
                _selX = Math.Min(x1, x2);
                _selY = Math.Min(y1, y2);
                _selW = Math.Max(MinSelectionDip, Math.Abs(x2 - x1));
                _selH = Math.Max(MinSelectionDip, Math.Abs(y2 - y1));
            }
            else
            {
                double left = _dragOrigX;
                double top = _dragOrigY;
                double right = _dragOrigX + _dragOrigW;
                double bottom = _dragOrigY + _dragOrigH;

                if (_dragMode.IndexOf('w') >= 0) left = Math.Max(0, Math.Min(right - MinSelectionDip, _dragOrigX + dx));
                if (_dragMode.IndexOf('e') >= 0) right = Math.Min(cw, Math.Max(left + MinSelectionDip, _dragOrigX + _dragOrigW + dx));
                if (_dragMode.IndexOf('n') >= 0) top = Math.Max(0, Math.Min(bottom - MinSelectionDip, _dragOrigY + dy));
                if (_dragMode.IndexOf('s') >= 0) bottom = Math.Min(ch, Math.Max(top + MinSelectionDip, _dragOrigY + _dragOrigH + dy));

                _selX = left;
                _selY = top;
                _selW = Math.Max(MinSelectionDip, right - left);
                _selH = Math.Max(MinSelectionDip, bottom - top);
            }

            // While dragging/resizing, reveal crisp live frozen screen underneath instead of stale previous translated crop!
            _selImage.Opacity = 0.0;
            UpdateOverlayLayout();
        }

        private void OnCanvasMouseUp(object sender, MouseButtonEventArgs e)
        {
            if (string.IsNullOrEmpty(_dragMode)) return;
            string finishedMode = _dragMode;
            bool didMove = _dragMoved;
            _dragMode = "";
            _dragMoved = false;
            try { _canvas.ReleaseMouseCapture(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.OnCanvasMouseUp", diagEx); }

            if (!didMove)
            {
                _selImage.Opacity = 1.0;
                return;
            }

            if (finishedMode == "new" && (_selW < 18 || _selH < 18))
            {
                _selX = _dragOrigX;
                _selY = _dragOrigY;
                _selW = _dragOrigW;
                _selH = _dragOrigH;
                _selImage.Opacity = 1.0;
                UpdateOverlayLayout();
                return;
            }

            RecropSelectionAndRetranslate();
        }

        private void RecropSelectionAndRetranslate()
        {
            if (!_isOverlayMode || _fullScreenBitmap == null) return;
            double cw = Math.Max(1.0, _canvas.ActualWidth);
            double ch = Math.Max(1.0, _canvas.ActualHeight);

            int px = Math.Max(0, Math.Min(_virtRectPx.Width - 1, (int)Math.Round(_selX / cw * _virtRectPx.Width)));
            int py = Math.Max(0, Math.Min(_virtRectPx.Height - 1, (int)Math.Round(_selY / ch * _virtRectPx.Height)));
            int pw = Math.Max(12, Math.Min(_virtRectPx.Width - px, (int)Math.Round(_selW / cw * _virtRectPx.Width)));
            int ph = Math.Max(12, Math.Min(_virtRectPx.Height - py, (int)Math.Round(_selH / ch * _virtRectPx.Height)));

            Bitmap newCrop = null;
            try
            {
                newCrop = _fullScreenBitmap.Clone(
                    new System.Drawing.Rectangle(px, py, pw, ph),
                    System.Drawing.Imaging.PixelFormat.Format32bppArgb);
            }
            catch
            {
                _selImage.Opacity = 1.0;
                return;
            }

            DisposeBitmapSafe(ref _capturedBitmap);
            _capturedBitmap = newCrop;
            _captureRectPx = new System.Drawing.Rectangle(_virtRectPx.Left + px, _virtRectPx.Top + py, pw, ph);
            _originalSource = ScreenshotCaptureOverlayWindow.CreateFrozenBitmapSource(_capturedBitmap);
            _overlaySource = null;
            _ocrBlocks = null;
            _lastResult = null;

            _selImage.Source = _originalSource;
            _selImage.Opacity = 1.0;
            CloseAiDrawer();
            UpdateOverlayLayout();
            StartOcrAndTranslateAsync();
        }
    }
}