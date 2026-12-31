using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;
using Color = System.Windows.Media.Color;
using Point = System.Windows.Point;
using Brushes = System.Windows.Media.Brushes;
using Rectangle = System.Windows.Shapes.Rectangle;

namespace DeskPilot
{
    /// <summary>
    /// Youdao/WeChat-style full-virtual-screen freeze-frame region selector.
    /// Captures all monitors into a frozen bitmap BEFORE displaying, dims the unselected area via CombinedGeometry,
    /// and returns a pixel-exact cropped Bitmap + physical screen rectangle on mouse release.
    /// </summary>
    public class ScreenshotCaptureOverlayWindow : Window
    {
        [DllImport("user32.dll")]
        private static extern int GetSystemMetrics(int nIndex);

        [DllImport("gdi32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool DeleteObject(IntPtr hObject);

        [DllImport("user32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool SetForegroundWindow(IntPtr hWnd);

        private const int SM_XVIRTUALSCREEN = 76;
        private const int SM_YVIRTUALSCREEN = 77;
        private const int SM_CXVIRTUALSCREEN = 78;
        private const int SM_CYVIRTUALSCREEN = 79;
        private static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
        private const uint SWP_SHOWWINDOW = 0x0040;

        private static bool _isCapturing;

        private readonly int _virtX;
        private readonly int _virtY;
        private readonly int _virtW;
        private readonly int _virtH;
        private Bitmap _fullScreenBitmap;
        private BitmapSource _fullScreenSource;
        private readonly Action<Bitmap, System.Drawing.Rectangle, Bitmap, System.Drawing.Rectangle, BitmapSource> _onCaptured;
        private readonly Action _onCancelled;

        private System.Windows.Controls.Image _bgImg;
        private Canvas _canvas;
        private Path _dimMaskPath;
        private RectangleGeometry _fullMaskGeo;
        private Rectangle _selBorder;
        private Ellipse[] _selHandles;
        private Border _sizeBadge;
        private TextBlock _sizeBadgeText;
        private Border _hintPill;

        private bool _dragging;
        private Point _startPt;
        private Point _currentPt;
        private bool _completed;
        private bool _renderHooked;
        private bool _selectionDirty;

        public static bool IsCapturing { get { return _isCapturing; } }

        public static void BeginCapture(Action<Bitmap, System.Drawing.Rectangle, Bitmap, System.Drawing.Rectangle> onCaptured, Action onCancelled)
        {
            BeginCapture(
                onCaptured == null
                    ? (Action<Bitmap, System.Drawing.Rectangle, Bitmap, System.Drawing.Rectangle, BitmapSource>)null
                    : delegate(Bitmap crop, System.Drawing.Rectangle rect, Bitmap full, System.Drawing.Rectangle virt, BitmapSource fullSrc)
                    {
                        onCaptured(crop, rect, full, virt);
                    },
                onCancelled);
        }

        public static void BeginCapture(Action<Bitmap, System.Drawing.Rectangle, Bitmap, System.Drawing.Rectangle, BitmapSource> onCaptured, Action onCancelled)
        {
            if (_isCapturing) return;
            _isCapturing = true;
            try
            {
                var win = new ScreenshotCaptureOverlayWindow(onCaptured, onCancelled);
                win.Show();
                win.Activate();
                win.Focus();
            }
            catch
            {
                _isCapturing = false;
                if (onCancelled != null) onCancelled();
            }
        }

        private ScreenshotCaptureOverlayWindow(Action<Bitmap, System.Drawing.Rectangle, Bitmap, System.Drawing.Rectangle, BitmapSource> onCaptured, Action onCancelled)
        {
            _onCaptured = onCaptured;
            _onCancelled = onCancelled;

            _virtX = GetSystemMetrics(SM_XVIRTUALSCREEN);
            _virtY = GetSystemMetrics(SM_YVIRTUALSCREEN);
            _virtW = Math.Max(1, GetSystemMetrics(SM_CXVIRTUALSCREEN));
            _virtH = Math.Max(1, GetSystemMetrics(SM_CYVIRTUALSCREEN));

            // Capture full virtual screen BEFORE creating/showing the overlay so menus/tooltips stay frozen!
            _fullScreenBitmap = new Bitmap(_virtW, _virtH, System.Drawing.Imaging.PixelFormat.Format32bppArgb);
            using (var g = Graphics.FromImage(_fullScreenBitmap))
            {
                g.CopyFromScreen(_virtX, _virtY, 0, 0, new System.Drawing.Size(_virtW, _virtH), CopyPixelOperation.SourceCopy);
            }

            WindowStyle = WindowStyle.None;
            ResizeMode = ResizeMode.NoResize;
            ShowInTaskbar = false;
            Topmost = true;
            AllowsTransparency = false;
            Background = Brushes.Black;
            Cursor = Cursors.Cross;

            double dpiScaleX = 1.0, dpiScaleY = 1.0;
            try
            {
                using (var g = Graphics.FromHwnd(IntPtr.Zero))
                {
                    dpiScaleX = g.DpiX / 96.0;
                    dpiScaleY = g.DpiY / 96.0;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("ScreenshotCaptureOverlayWindow.BeginCapture", diagEx); }

            Left = _virtX / dpiScaleX;
            Top = _virtY / dpiScaleY;
            Width = _virtW / dpiScaleX;
            Height = _virtH / dpiScaleY;

            BuildVisualTree();

            SourceInitialized += delegate
            {
                try
                {
                    var hwnd = new WindowInteropHelper(this).Handle;
                    if (hwnd != IntPtr.Zero)
                    {
                        SetWindowPos(hwnd, HWND_TOPMOST, _virtX, _virtY, _virtW, _virtH, SWP_SHOWWINDOW);
                        SetForegroundWindow(hwnd);
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("ScreenshotCaptureOverlayWindow.BeginCapture", diagEx); }
            };

            KeyDown += delegate(object s, KeyEventArgs e)
            {
                if (e.Key == Key.Escape)
                {
                    CancelAndClose();
                }
            };

            Closed += delegate
            {
                _isCapturing = false;
                UnhookSelectionRender();
                if (_bgImg != null)
                {
                    _bgImg.Source = null;
                    _bgImg = null;
                }
                _fullScreenSource = null;
                Content = null;
                if (_fullScreenBitmap != null)
                {
                    try { _fullScreenBitmap.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotCaptureOverlayWindow.BeginCapture", diagEx); }
                    _fullScreenBitmap = null;
                }
                if (!_completed && _onCancelled != null)
                {
                    try { _onCancelled(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotCaptureOverlayWindow.BeginCapture", diagEx); }
                }
            };
        }

        private void BuildVisualTree()
        {
            var root = new Grid();

            _fullScreenSource = CreateFrozenBitmapSource(_fullScreenBitmap);
            _bgImg = new System.Windows.Controls.Image
            {
                Source = _fullScreenSource,
                Stretch = Stretch.Fill,
                SnapsToDevicePixels = true
            };
            RenderOptions.SetBitmapScalingMode(_bgImg, BitmapScalingMode.NearestNeighbor);
            root.Children.Add(_bgImg);

            _fullMaskGeo = new RectangleGeometry(new Rect(0, 0, 10000, 10000));
            _dimMaskPath = new Path
            {
                Fill = new SolidColorBrush(Color.FromArgb(115, 0, 0, 0)),
                Data = _fullMaskGeo,
                IsHitTestVisible = false
            };
            root.Children.Add(_dimMaskPath);

            _canvas = new Canvas { Background = Brushes.Transparent };
            _selBorder = new Rectangle
            {
                Stroke = UiTheme.BrushHex("#F04E3E"),
                StrokeThickness = 1.8,
                Fill = Brushes.Transparent,
                Visibility = Visibility.Collapsed,
                IsHitTestVisible = false
            };
            _canvas.Children.Add(_selBorder);

            _selHandles = new Ellipse[8];
            for (int hi = 0; hi < 8; hi++)
            {
                var dot = new Ellipse
                {
                    Width = 8.5,
                    Height = 8.5,
                    Fill = Brushes.White,
                    Stroke = UiTheme.BrushHex("#F04E3E"),
                    StrokeThickness = 1.5,
                    Visibility = Visibility.Collapsed,
                    IsHitTestVisible = false
                };
                _selHandles[hi] = dot;
                _canvas.Children.Add(dot);
            }

            _sizeBadgeText = new TextBlock
            {
                Text = "0 × 0",
                Foreground = Brushes.White,
                FontSize = 11.5,
                FontWeight = FontWeights.Medium,
                FontFamily = new System.Windows.Media.FontFamily("Microsoft YaHei UI")
            };
            _sizeBadge = new Border
            {
                Background = UiTheme.BrushHex("#2B2D30", 235),
                BorderBrush = UiTheme.BrushHex("#4A4D54", 200),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(4),
                Padding = new Thickness(7, 2.5, 7, 2.5),
                Child = _sizeBadgeText,
                Visibility = Visibility.Collapsed,
                IsHitTestVisible = false
            };
            _canvas.Children.Add(_sizeBadge);

            _hintPill = new Border
            {
                Background = UiTheme.BrushHex("#2B2D30", 238),
                BorderBrush = UiTheme.BrushHex("#4A4D54", 190),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(15),
                Padding = new Thickness(14, 6, 14, 6),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Top,
                Margin = new Thickness(0, 22, 0, 0),
                IsHitTestVisible = false,
                Child = new TextBlock
                {
                    Text = "拖动框选要翻译的区域 · 松开立即原位翻译 · 右键或 Esc 退出",
                    Foreground = UiTheme.BrushHex("#F1F5F9"),
                    FontSize = 12,
                    FontWeight = FontWeights.Medium,
                    FontFamily = new System.Windows.Media.FontFamily("Microsoft YaHei UI")
                }
            };

            root.Children.Add(_canvas);
            root.Children.Add(_hintPill);
            Content = root;

            _canvas.SizeChanged += delegate
            {
                _fullMaskGeo.Rect = new Rect(0, 0, Math.Max(1, _canvas.ActualWidth), Math.Max(1, _canvas.ActualHeight));
            };

            _canvas.MouseLeftButtonDown += OnMouseDown;
            _canvas.MouseMove += OnMouseMove;
            _canvas.MouseLeftButtonUp += OnMouseUp;
            _canvas.MouseRightButtonDown += delegate { CancelAndClose(); };
        }

        private void HookSelectionRender()
        {
            if (!_renderHooked)
            {
                _renderHooked = true;
                CompositionTarget.Rendering += OnSelectionRendering;
            }
        }

        private void UnhookSelectionRender()
        {
            _selectionDirty = false;
            if (_renderHooked)
            {
                _renderHooked = false;
                CompositionTarget.Rendering -= OnSelectionRendering;
            }
        }

        private void OnSelectionRendering(object sender, EventArgs e)
        {
            if (!_dragging)
            {
                UnhookSelectionRender();
                return;
            }
            if (!_selectionDirty) return;
            _selectionDirty = false;
            UpdateSelectionVisual();
        }

        private void OnMouseDown(object sender, MouseButtonEventArgs e)
        {
            _dragging = true;
            _startPt = e.GetPosition(_canvas);
            _currentPt = _startPt;
            _selectionDirty = false;
            _canvas.CaptureMouse();
            _hintPill.Visibility = Visibility.Collapsed;
            HookSelectionRender();
            UpdateSelectionVisual();
        }

        private void OnMouseMove(object sender, MouseEventArgs e)
        {
            if (!_dragging) return;
            _currentPt = e.GetPosition(_canvas);
            _selectionDirty = true;
        }

        private void OnMouseUp(object sender, MouseEventArgs e)
        {
            if (!_dragging) return;
            _dragging = false;
            UnhookSelectionRender();
            _canvas.ReleaseMouseCapture();
            _currentPt = e.GetPosition(_canvas);

            double x = Math.Min(_startPt.X, _currentPt.X);
            double y = Math.Min(_startPt.Y, _currentPt.Y);
            double w = Math.Abs(_currentPt.X - _startPt.X);
            double h = Math.Abs(_currentPt.Y - _startPt.Y);

            double cw = Math.Max(1.0, _canvas.ActualWidth);
            double ch = Math.Max(1.0, _canvas.ActualHeight);

            int px = Math.Max(0, Math.Min(_virtW - 1, (int)Math.Round(x / cw * _virtW)));
            int py = Math.Max(0, Math.Min(_virtH - 1, (int)Math.Round(y / ch * _virtH)));
            int pw = Math.Max(0, Math.Min(_virtW - px, (int)Math.Round(w / cw * _virtW)));
            int ph = Math.Max(0, Math.Min(_virtH - py, (int)Math.Round(h / ch * _virtH)));

            if (pw < 12 || ph < 12)
            {
                CancelAndClose();
                return;
            }

            Bitmap cropped = null;
            try
            {
                cropped = _fullScreenBitmap.Clone(new System.Drawing.Rectangle(px, py, pw, ph), System.Drawing.Imaging.PixelFormat.Format32bppArgb);
            }
            catch
            {
                CancelAndClose();
                return;
            }

            var screenRectPx = new System.Drawing.Rectangle(_virtX + px, _virtY + py, pw, ph);
            var virtRectPx = new System.Drawing.Rectangle(_virtX, _virtY, _virtW, _virtH);
            Bitmap transferFull = _fullScreenBitmap;
            _fullScreenBitmap = null; // Ownership transfers cleanly to the translation overlay for zero-flicker resize!
            BitmapSource transferFullSource = _fullScreenSource;
            _fullScreenSource = null;
            _completed = true;

            try
            {
                if (_onCaptured != null && cropped != null)
                {
                    // Show the translation overlay BEFORE closing this capture window so there is ZERO desktop flash!
                    _onCaptured(cropped, screenRectPx, transferFull, virtRectPx, transferFullSource);
                    cropped = null;
                    transferFull = null;
                }
            }
            finally
            {
                if (cropped != null) try { cropped.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotCaptureOverlayWindow.OnMouseUp", diagEx); }
                if (transferFull != null) try { transferFull.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotCaptureOverlayWindow.OnMouseUp", diagEx); }
                Close();
            }
        }

        private void UpdateSelectionVisual()
        {
            double x = Math.Min(_startPt.X, _currentPt.X);
            double y = Math.Min(_startPt.Y, _currentPt.Y);
            double w = Math.Abs(_currentPt.X - _startPt.X);
            double h = Math.Abs(_currentPt.Y - _startPt.Y);

            if (w < 2 || h < 2)
            {
                _selBorder.Visibility = Visibility.Collapsed;
                _sizeBadge.Visibility = Visibility.Collapsed;
                if (_selHandles != null)
                {
                    for (int i = 0; i < _selHandles.Length; i++) _selHandles[i].Visibility = Visibility.Collapsed;
                }
                _dimMaskPath.Data = _fullMaskGeo;
                return;
            }

            _selBorder.Visibility = Visibility.Visible;
            Canvas.SetLeft(_selBorder, x);
            Canvas.SetTop(_selBorder, y);
            _selBorder.Width = w;
            _selBorder.Height = h;

            if (_selHandles != null)
            {
                double r = 4.25;
                double[] hxs = new[] { x, x + w * 0.5, x + w, x + w, x + w, x + w * 0.5, x, x };
                double[] hys = new[] { y, y, y, y + h * 0.5, y + h, y + h, y + h, y + h * 0.5 };
                for (int i = 0; i < 8; i++)
                {
                    _selHandles[i].Visibility = Visibility.Visible;
                    Canvas.SetLeft(_selHandles[i], hxs[i] - r);
                    Canvas.SetTop(_selHandles[i], hys[i] - r);
                }
            }

            _dimMaskPath.Data = new CombinedGeometry(
                GeometryCombineMode.Exclude,
                _fullMaskGeo,
                new RectangleGeometry(new Rect(x, y, w, h)));

            double cw = Math.Max(1.0, _canvas.ActualWidth);
            double ch = Math.Max(1.0, _canvas.ActualHeight);
            int pw = (int)Math.Round(w / cw * _virtW);
            int ph = (int)Math.Round(h / ch * _virtH);
            _sizeBadgeText.Text = string.Format("{0} × {1} px", pw, ph);
            _sizeBadge.Visibility = Visibility.Visible;

            double badgeY = y - 28;
            if (badgeY < 6) badgeY = y + h + 6;
            double badgeX = x;
            if (badgeX + 110 > cw) badgeX = Math.Max(4, cw - 110);
            Canvas.SetLeft(_sizeBadge, badgeX);
            Canvas.SetTop(_sizeBadge, badgeY);
        }

        private void CancelAndClose()
        {
            _dragging = false;
            UnhookSelectionRender();
            try { _canvas.ReleaseMouseCapture(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotCaptureOverlayWindow.CancelAndClose", diagEx); }
            Close();
        }

        internal static BitmapSource CreateFrozenBitmapSource(Bitmap bmp)
        {
            if (bmp == null) return null;
            IntPtr hBitmap = bmp.GetHbitmap();
            try
            {
                BitmapSource src = Imaging.CreateBitmapSourceFromHBitmap(
                    hBitmap,
                    IntPtr.Zero,
                    Int32Rect.Empty,
                    BitmapSizeOptions.FromEmptyOptions());
                src.Freeze();
                return src;
            }
            finally
            {
                DeleteObject(hBitmap);
            }
        }
    }
}
