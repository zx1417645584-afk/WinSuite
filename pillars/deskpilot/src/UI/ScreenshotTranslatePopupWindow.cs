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
    /// <summary>
    /// Minimalist Youdao-style frameless screenshot translation overlay:
    /// - Zero top titlebar / zero footer / zero card padding around the translated image
    /// - Dimmed full-screen frozen backdrop + crisp coral-red (#F04E3E) selection frame with 8 live resize handles
    /// - Sleek single-row dark (#2B2D30) floating toolbar directly underneath:
    ///   [检测到xx ⌄ ⇄ 简体中文 ⌄ | 对照开关 原/译 复制 | 主面板 贴图 重译 关闭 | 原▾提取文本 总结 润色 AI翻译]
    /// - One-click Pin transitions seamlessly to a transparent, click-through floating widget and releases the full-screen bitmap.
    /// - Strictly disposes all bitmaps on close (0 memory retention).
    /// </summary>
    public partial class ScreenshotTranslatePopupWindow : Window
    {
        [DllImport("user32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool SetForegroundWindow(IntPtr hWnd);

        private static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
        private const uint SWP_SHOWWINDOW = 0x0040;

        private const double ToolbarHeight = 44.0;
        private const double ToolbarGap = 10.0;
        private const double HandleDiameter = 8.5;
        private const double MinSelectionDip = 28.0;

        private readonly DesktopEngine _engine;
        private readonly Action _onRecapture;
        private readonly Action<string, string> _onOpenInMainTab;
        private readonly Action<TranslateHistoryItem> _onHistoryAdded;

        private Bitmap _fullScreenBitmap;
        private BitmapSource _fullScreenSource;
        private readonly System.Drawing.Rectangle _virtRectPx;
        private System.Drawing.Rectangle _captureRectPx;

        private Bitmap _capturedBitmap;
        private BitmapSource _originalSource;
        private BitmapSource _overlaySource;
        private List<OcrTextBlock> _ocrBlocks;
        private ScreenshotTranslateResult _lastResult;
        private CancellationTokenSource _cts;
        private CancellationTokenSource _aiDrawerCts;

        private string _sourceLang;
        private string _targetLang;
        private bool _showOverlayImage = true;
        private bool _compareEnabled;
        private bool _isOverlayMode;
        private bool _isPinned;
        private bool _isBusy;
        private string _extractMode = "orig"; // "orig" | "trans"
        private string _activeDrawerMode = ""; // "" | "extract" | "summarize" | "polish"

        private double _dpiX = 1.0;
        private double _dpiY = 1.0;

        // Selection rectangle in overlay canvas DIP coordinates (or pinned screen DIPs)
        private double _selX;
        private double _selY;
        private double _selW;
        private double _selH;

        // Interactive drag/resize state (Overlay Mode)
        private string _dragMode = ""; // "" | "move" | "new" | "nw"|"n"|"ne"|"e"|"se"|"s"|"sw"|"w"
        private Point _dragStartPt;
        private double _dragOrigX;
        private double _dragOrigY;
        private double _dragOrigW;
        private double _dragOrigH;
        private bool _dragMoved;

        // Core visual tree elements
        private Grid _rootGrid;
        private System.Windows.Controls.Image _bgImg;
        private Path _dimMaskPath;
        private RectangleGeometry _fullMaskGeo;
        private Canvas _canvas;

        // Selection box & 8 circular handles
        private Border _selBox;
        private System.Windows.Controls.Image _selImage;
        private Border _loadingBar;
        private Border _selShadow;
        private Ellipse[] _handles;

        // Floating dark toolbar & controls
        private Border _toolbarHost;
        private TextBlock _srcLangText;
        private TextBlock _dstLangText;
        private Border _compareTrack;
        private Ellipse _compareKnob;
        private Button _btnOverlayToggle;
        private Button _btnCopyIcon;
        private Button _btnPinIcon;
        private TextBlock _extractPrefixText;
        private Border _toastPill;
        private TextBlock _toastText;
        private System.Windows.Threading.DispatcherTimer _toastTimer;

        // Side-by-side compare panel (shown when 对照 is ON)
        private Border _comparePanel;
        private TextBox _compareTextBox;
        private TextBlock _compareHeadingText;

        // Floating AI / Extract drawer below toolbar
        private Border _aiDrawer;
        private TextBlock _aiDrawerTitle;
        private TextBox _aiDrawerBox;
        private Button _aiDrawerCopyBtn;
        private Button _aiDrawerActionBtn;

        public bool IsPinned { get { return _isPinned; } }

        public ScreenshotTranslatePopupWindow(
            DesktopEngine engine,
            Bitmap capturedBitmap,
            System.Drawing.Rectangle captureRectPx,
            Bitmap fullScreenBitmap,
            System.Drawing.Rectangle virtualScreenPx,
            Action onRecapture,
            Action<string, string> onOpenInMainTab,
            Action<TranslateHistoryItem> onHistoryAdded,
            BitmapSource fullScreenSource = null)
        {
            _engine = engine;
            _capturedBitmap = capturedBitmap;
            _captureRectPx = captureRectPx;
            _fullScreenBitmap = fullScreenBitmap;
            _virtRectPx = virtualScreenPx;
            _onRecapture = onRecapture;
            _onOpenInMainTab = onOpenInMainTab;
            _onHistoryAdded = onHistoryAdded;

            var tCfg = (_engine != null && _engine.Config != null && _engine.Config.Translate != null)
                ? _engine.Config.Translate
                : new TranslateConfig();

            _sourceLang = string.IsNullOrEmpty(tCfg.SourceLang) ? "auto" : tCfg.SourceLang;
            _targetLang = string.IsNullOrEmpty(tCfg.TargetLang) ? "zh" : tCfg.TargetLang;
            _showOverlayImage = tCfg.DefaultOverlayMode;
            _compareEnabled = !tCfg.DefaultOverlayMode;

            _originalSource = ScreenshotCaptureOverlayWindow.CreateFrozenBitmapSource(_capturedBitmap);
            _isOverlayMode = (_fullScreenBitmap != null && _virtRectPx.Width > 0 && _virtRectPx.Height > 0);
            if (_isOverlayMode)
            {
                _fullScreenSource = fullScreenSource ?? ScreenshotCaptureOverlayWindow.CreateFrozenBitmapSource(_fullScreenBitmap);
            }
            else
            {
                _isPinned = true;
            }

            InitDpiScale();

            Title = "DeskPilot · 截屏翻译";
            WindowStyle = WindowStyle.None;
            ResizeMode = ResizeMode.NoResize;
            AllowsTransparency = true;
            Background = Brushes.Transparent;
            Topmost = true;
            ShowInTaskbar = false;
            FontFamily = new FontFamily("Microsoft YaHei UI");
            UseLayoutRounding = true;
            SnapsToDevicePixels = true;
            TextOptions.SetTextFormattingMode(this, TextFormattingMode.Display);
            TextOptions.SetTextRenderingMode(this, TextRenderingMode.ClearType);

            if (_isOverlayMode)
            {
                Left = _virtRectPx.Left / _dpiX;
                Top = _virtRectPx.Top / _dpiY;
                Width = _virtRectPx.Width / _dpiX;
                Height = _virtRectPx.Height / _dpiY;
                _selX = (_captureRectPx.Left - _virtRectPx.Left) / _dpiX;
                _selY = (_captureRectPx.Top - _virtRectPx.Top) / _dpiY;
                _selW = Math.Max(MinSelectionDip, _captureRectPx.Width / _dpiX);
                _selH = Math.Max(MinSelectionDip, _captureRectPx.Height / _dpiY);
            }
            else
            {
                _selX = _captureRectPx.Left / _dpiX;
                _selY = _captureRectPx.Top / _dpiY;
                _selW = Math.Max(MinSelectionDip, _captureRectPx.Width / _dpiX);
                _selH = Math.Max(MinSelectionDip, _captureRectPx.Height / _dpiY);
            }

            BuildVisualTree();

            SourceInitialized += delegate
            {
                if (_isOverlayMode)
                {
                    try
                    {
                        var hwnd = new WindowInteropHelper(this).Handle;
                        if (hwnd != IntPtr.Zero)
                        {
                            SetWindowPos(hwnd, HWND_TOPMOST, _virtRectPx.Left, _virtRectPx.Top, _virtRectPx.Width, _virtRectPx.Height, SWP_SHOWWINDOW);
                            SetForegroundWindow(hwnd);
                        }
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.SetForegroundWindow", diagEx); }
                }
            };

            KeyDown += delegate(object s, KeyEventArgs e)
            {
                if (e.Key == Key.Escape)
                {
                    Close();
                    e.Handled = true;
                }
                else if (e.Key == Key.C && (Keyboard.Modifiers & ModifierKeys.Control) == ModifierKeys.Control)
                {
                    if (!(Keyboard.FocusedElement is TextBox))
                    {
                        CopyTranslation();
                        e.Handled = true;
                    }
                }
            };

            Loaded += delegate
            {
                if (_isOverlayMode)
                {
                    SyncSelectionFromPhysicalRect();
                    UpdateOverlayLayout();
                }
                else
                {
                    LayoutPinnedWindow();
                }
                StartOcrAndTranslateAsync();
            };

            Closed += delegate
            {
                CancelInFlight();
                CancelAiDrawer();
                if (_toastTimer != null) { try { _toastTimer.Stop(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.SetForegroundWindow", diagEx); } _toastTimer = null; }
                if (_bgImg != null) _bgImg.Source = null;
                if (_selImage != null) _selImage.Source = null;
                Content = null;
                _originalSource = null;
                _overlaySource = null;
                _fullScreenSource = null;
                DisposeBitmapSafe(ref _capturedBitmap);
                DisposeBitmapSafe(ref _fullScreenBitmap);
            };
        }

        private void InitDpiScale()
        {
            _dpiX = 1.0;
            _dpiY = 1.0;
            try
            {
                using (var g = Graphics.FromHwnd(IntPtr.Zero))
                {
                    if (g.DpiX > 0) _dpiX = g.DpiX / 96.0;
                    if (g.DpiY > 0) _dpiY = g.DpiY / 96.0;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.InitDpiScale", diagEx); }
        }

        private static void DisposeBitmapSafe(ref Bitmap bmp)
        {
            if (bmp != null)
            {
                try { bmp.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("ScreenshotTranslatePopupWindow.DisposeBitmapSafe", diagEx); }
                bmp = null;
            }
        }

        private void SyncSelectionFromPhysicalRect()
        {
            if (!_isOverlayMode || _canvas == null) return;
            double cw = _canvas.ActualWidth > 1 ? _canvas.ActualWidth : Width;
            double ch = _canvas.ActualHeight > 1 ? _canvas.ActualHeight : Height;
            if (cw <= 1 || ch <= 1 || _virtRectPx.Width <= 0 || _virtRectPx.Height <= 0) return;

            _selX = (_captureRectPx.Left - _virtRectPx.Left) * (cw / _virtRectPx.Width);
            _selY = (_captureRectPx.Top - _virtRectPx.Top) * (ch / _virtRectPx.Height);
            _selW = Math.Max(MinSelectionDip, _captureRectPx.Width * (cw / _virtRectPx.Width));
            _selH = Math.Max(MinSelectionDip, _captureRectPx.Height * (ch / _virtRectPx.Height));
        }

        private void BuildVisualTree()
        {
            _rootGrid = new Grid { Background = null };

            // Layer 0: Frozen full-screen screenshot (Overlay Mode only)
            _bgImg = new System.Windows.Controls.Image
            {
                Source = _fullScreenSource,
                Stretch = Stretch.Fill,
                SnapsToDevicePixels = true,
                Visibility = _isOverlayMode ? Visibility.Visible : Visibility.Collapsed,
                IsHitTestVisible = false
            };
            RenderOptions.SetBitmapScalingMode(_bgImg, BitmapScalingMode.NearestNeighbor);
            _rootGrid.Children.Add(_bgImg);

            // Layer 1: Clean dark dim mask with cutout at selection box (Overlay Mode only)
            _fullMaskGeo = new RectangleGeometry(new Rect(0, 0, Math.Max(1, Width), Math.Max(1, Height)));
            _dimMaskPath = new Path
            {
                Fill = new SolidColorBrush(Color.FromArgb(115, 0, 0, 0)),
                Data = _fullMaskGeo,
                Visibility = _isOverlayMode ? Visibility.Visible : Visibility.Collapsed,
                IsHitTestVisible = false
            };
            _rootGrid.Children.Add(_dimMaskPath);

            // Layer 2: Interactive overlay canvas (Transparent = captures clicks in overlay mode; null = click-through in pinned mode!)
            _canvas = new Canvas
            {
                Background = _isOverlayMode ? Brushes.Transparent : null
            };
            _canvas.SizeChanged += delegate
            {
                if (_isOverlayMode)
                {
                    _fullMaskGeo.Rect = new Rect(0, 0, Math.Max(1, _canvas.ActualWidth), Math.Max(1, _canvas.ActualHeight));
                    UpdateOverlayLayout();
                }
            };
            _canvas.MouseLeftButtonDown += OnCanvasMouseDown;
            _canvas.MouseMove += OnCanvasMouseMove;
            _canvas.MouseLeftButtonUp += OnCanvasMouseUp;
            _canvas.MouseRightButtonDown += delegate(object s, MouseButtonEventArgs e)
            {
                if (_isOverlayMode && !IsInsideFloatingUi(e.OriginalSource as DependencyObject))
                {
                    Close();
                    e.Handled = true;
                }
            };

            // Subtle drop shadow behind selection box in pinned mode
            _selShadow = new Border
            {
                Background = Brushes.Black,
                Opacity = 0.0,
                IsHitTestVisible = false,
                Effect = new DropShadowEffect
                {
                    Color = Colors.Black,
                    BlurRadius = 18,
                    ShadowDepth = 4,
                    Direction = 270,
                    Opacity = 0.42
                }
            };
            _canvas.Children.Add(_selShadow);

            // Frameless Selection Box: pure edge-to-edge image + crisp coral-red #F04E3E border
            var selInner = new Grid();
            _selImage = new System.Windows.Controls.Image
            {
                Source = _originalSource,
                Stretch = Stretch.Fill,
                SnapsToDevicePixels = true
            };
            RenderOptions.SetBitmapScalingMode(_selImage, BitmapScalingMode.HighQuality);
            selInner.Children.Add(_selImage);

            // Ultra-thin 2.5px coral-red loading indicator along bottom inside edge while OCR/DeepSeek runs
            _loadingBar = new Border
            {
                Height = 2.5,
                Background = UiTheme.BrushHex("#F04E3E"),
                VerticalAlignment = VerticalAlignment.Bottom,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Opacity = 0.9,
                Visibility = Visibility.Collapsed,
                IsHitTestVisible = false
            };
            selInner.Children.Add(_loadingBar);

            _selBox = new Border
            {
                BorderBrush = UiTheme.BrushHex("#F04E3E"),
                BorderThickness = new Thickness(1.8),
                Background = Brushes.Transparent,
                Cursor = Cursors.SizeAll,
                Child = selInner
            };
            _selBox.MouseLeftButtonDown += OnSelectionBoxMouseDown;
            _canvas.Children.Add(_selBox);

            // 8 Circular Resize Handles (white fill + coral-red rim, matching reference screenshot)
            string[] handleTags = new[] { "nw", "n", "ne", "e", "se", "s", "sw", "w" };
            Cursor[] handleCursors = new[]
            {
                Cursors.SizeNWSE, Cursors.SizeNS, Cursors.SizeNESW, Cursors.SizeWE,
                Cursors.SizeNWSE, Cursors.SizeNS, Cursors.SizeNESW, Cursors.SizeWE
            };
            _handles = new Ellipse[8];
            for (int i = 0; i < 8; i++)
            {
                var h = new Ellipse
                {
                    Width = HandleDiameter,
                    Height = HandleDiameter,
                    Fill = Brushes.White,
                    Stroke = UiTheme.BrushHex("#F04E3E"),
                    StrokeThickness = 1.5,
                    Tag = handleTags[i],
                    Cursor = handleCursors[i],
                    Visibility = _isOverlayMode ? Visibility.Visible : Visibility.Collapsed
                };
                h.MouseLeftButtonDown += OnHandleMouseDown;
                _handles[i] = h;
                _canvas.Children.Add(h);
            }

            // Side-by-Side Compare Card (visible when 对照 toggle is ON)
            BuildComparePanel();
            _canvas.Children.Add(_comparePanel);

            // Sleek Dark Floating Toolbar (exact reference layout!)
            BuildFloatingToolbar();
            _canvas.Children.Add(_toolbarHost);

            // Floating AI / Extract Text Drawer (visible when 提取文本 / 总结 / 润色 clicked)
            BuildAiDrawer();
            _canvas.Children.Add(_aiDrawer);

            // Compact Toast Feedback Pill (e.g. "✓ 已复制译文")
            _toastText = new TextBlock
            {
                Text = "",
                FontSize = 11.5,
                Foreground = Brushes.White,
                FontWeight = FontWeights.Medium
            };
            _toastPill = new Border
            {
                Background = UiTheme.BrushHex("#1F2125", 242),
                BorderBrush = UiTheme.BrushHex("#44474E"),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(4),
                Padding = new Thickness(10, 4, 10, 4),
                Child = _toastText,
                Visibility = Visibility.Collapsed,
                IsHitTestVisible = false,
                Effect = new DropShadowEffect { Color = Colors.Black, BlurRadius = 10, ShadowDepth = 2, Opacity = 0.35 }
            };
            _canvas.Children.Add(_toastPill);

            _rootGrid.Children.Add(_canvas);
            Content = _rootGrid;

            UpdateCompareToggleVisual();
            UpdateOverlayToggleVisual();
            UpdatePinButtonVisual();
            UpdateLanguageLabels();
        }
    }
}