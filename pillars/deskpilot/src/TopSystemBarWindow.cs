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
    /// <summary>
    /// Full-featured floating top-center native system icon bar with Dock-parity visual & upward wave animation engine:
    /// - Hosts pure Windows native system icons (此电脑 / 用户文件夹 / 回收站 / 控制面板 / 网络) without cluttered inline labels
    /// - Supports glass_pill / reflection / minimal styles, desktop / smart / topmost layer modes,
    ///   non-overlapping horizontal wave magnification & upward bounce, mirror reflections, and live real-time tuning
    /// - 0% idle CPU/GPU when mouse is away from the bar
    /// </summary>
    public partial class TopSystemBarWindow : Window
    {
        private const int GWL_EXSTYLE = -20;
        private const int GWLP_HWNDPARENT = -8;
        private const int WS_EX_TOOLWINDOW = 0x00000080;
        private const int WS_EX_APPWINDOW = 0x00040000;
        private const int WS_EX_NOACTIVATE = 0x08000000;
        private const int WM_MOUSEACTIVATE = 0x0021;
        private const int MA_NOACTIVATE = 3;
        private const int WM_WINDOWPOSCHANGING = 0x0046;
        private static readonly IntPtr HWND_BOTTOM = new IntPtr(1);
        private static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
        private static readonly IntPtr HWND_NOTOPMOST = new IntPtr(-2);
        private const uint SWP_NOSIZE = 0x0001;
        private const uint SWP_NOMOVE = 0x0002;
        private const uint SWP_NOZORDER = 0x0004;
        private const uint SWP_NOACTIVATE = 0x0010;
        private const int DWMWA_CLOAKED = 14;

        [StructLayout(LayoutKind.Sequential)]
        private struct WINDOWPOS
        {
            public IntPtr hwnd;
            public IntPtr hwndInsertAfter;
            public int x;
            public int y;
            public int cx;
            public int cy;
            public uint flags;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct RECT
        {
            public int Left;
            public int Top;
            public int Right;
            public int Bottom;
        }

        [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")]
        private static extern IntPtr GetWindowLongPtr64(IntPtr hWnd, int nIndex);

        [DllImport("user32.dll", EntryPoint = "SetWindowLongPtrW")]
        private static extern IntPtr SetWindowLongPtr64(IntPtr hWnd, int nIndex, IntPtr dwNewLong);

        [DllImport("user32.dll")]
        private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        private static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetClassNameW(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

        private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern bool IsWindowVisible(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool IsIconic(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern bool IsZoomed(IntPtr hWnd);

        [DllImport("user32.dll")]
        private static extern int GetWindowLong(IntPtr hWnd, int nIndex);

        [StructLayout(LayoutKind.Sequential)]
        private struct POINT
        {
            public int X;
            public int Y;
        }

        [DllImport("user32.dll")]
        private static extern bool GetCursorPos(out POINT lpPoint);

        [DllImport("dwmapi.dll")]
        private static extern int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out int pvAttribute, int cbAttribute);

        private sealed class NativeEntry
        {
            public string Id;
            public string Label;
            public string ShellPath;
            public uint FallbackStockIconId;
            public string LaunchTarget;
            public string LaunchArgs;
            public bool IsRecycleBin;
        }

        private sealed class TopSlot
        {
            public NativeEntry Entry;
            public Border MainHost;
            public ScaleTransform MainScale;
            public TranslateTransform MainTranslate;
            public DropShadowEffect IconShadow;
            public Canvas RefHost;
            public ScaleTransform RefScale;
            public TranslateTransform RefTranslate;
            public double CurrentScale = 1.0;
            public double TargetScale = 1.0;
            public double CurrentLift = 0.0;
            public double TargetLift = 0.0;
            public double RestCenterX;
            public double LiveCenterX;
            public double RestLeft;
            public double RestCenterY;
            public double LiveCenterY;
            public double RestTop;
            public int LastMainZ = int.MinValue;
            public int LastRefZ = int.MinValue;
            public bool LastGlowActive;
        }

        private static TopSystemBarWindow _activeInstance;

        private readonly DesktopEngine _engine;
        private readonly Action _onOpenSettings;
        private readonly Action _onConfigChanged;

        private readonly Canvas _rootCanvas;
        private readonly Canvas _barVisualHost;
        private readonly RotateTransform _barRotateTransform;
        private readonly Border _hitStrip;
        private readonly Border _pillBackdrop;
        private readonly ScaleTransform _pillScale = new ScaleTransform(1.0, 1.0);
        private readonly TranslateTransform _pillTranslate = new TranslateTransform();
        private readonly TransformGroup _pillTransformGroup = new TransformGroup();
        private DropShadowEffect _pillRestShadow;
        private bool _pillShadowSuppressed;
        private double _restPillW;
        private double _restPillH;
        private double _restPillLeft;
        private double _restPillTop;
        private double _livePillW;
        private double _livePillH;
        private double _livePillLeft;
        private double _livePillTop;
        private readonly Border _innerRim;
        private readonly System.Windows.Shapes.Rectangle _pillGlassRect;
        private readonly LiquidGlassShaderEffect _pillShader;
        private bool _pillGpuSubscribed;
        private bool _pillGpuEnabled;
        private readonly Canvas _itemsCanvas;
        private readonly Grid _tooltipContainer;
        private readonly TranslateTransform _tooltipTranslate;
        private readonly Polygon _tooltipArrowUp;
        private readonly TextBlock _tooltipText;
        private readonly List<TopSlot> _slots = new List<TopSlot>();

        private Image _recycleIconImg;
        private Image _recycleShadowImg;
        private Image _recycleRefImg;

        private bool _isVertical;
        private double _tiltDeg;
        private double _allocatedTiltDeg;
        private double _rotCenterX;
        private double _rotCenterY;
        private int _baseSize = 28;
        private int _iconGap = 12;
        private int _refHeight = 0;
        private int _refGap = 0;
        private double _baselineX = 180;
        private double _baselineY = 64;
        private double _visualRestTop = 30;
        private double _winW = 360;
        private double _winH = 120;
        private double _dpiX = 1.0;
        private double _dpiY = 1.0;
        private double _lastLiveTotalSpan = -1;
        private double _tooltipW;
        private double _tooltipH;
        private double _tooltipLiveX;
        private double _tooltipLiveY;
        private bool _tooltipPositioned;

        private bool _mouseInside;
        private double _mouseX;
        private double _mouseY;
        private double _smoothMouseX;
        private double _smoothMouseY;
        private bool _hasSmoothMouse;
        private int _hoveredIndex = -1;
        private bool _isRenderingHooked;
        private readonly Stopwatch _frameClock = new Stopwatch();
        private long _lastFrameTicks;
        private bool _hiddenByFullscreen;
        private bool _isClosed;

        private static readonly Brush _hitStripBrush;
        private static readonly Brush _innerRimBrush;
        private static readonly Brush _tooltipBgBrush;
        private static readonly Brush _tooltipBorderBrush;
        private static readonly DropShadowEffect _tooltipShadow;

        static TopSystemBarWindow()
        {
            var hsb = new SolidColorBrush(Color.FromArgb(1, 0, 0, 0)); hsb.Freeze(); _hitStripBrush = hsb;
            var irb = new LinearGradientBrush(Color.FromArgb(75, 255, 255, 255), Color.FromArgb(12, 255, 255, 255), new Point(0, 0), new Point(0, 1));
            irb.Freeze(); _innerRimBrush = irb;
            var tbg = new SolidColorBrush(Color.FromArgb(220, 32, 37, 46)); tbg.Freeze(); _tooltipBgBrush = tbg;
            var tbr = new SolidColorBrush(Color.FromArgb(95, 255, 255, 255)); tbr.Freeze(); _tooltipBorderBrush = tbr;
            var tsh = new DropShadowEffect { Color = Colors.Black, BlurRadius = 10, ShadowDepth = 2, Opacity = 0.55 };
            tsh.Freeze(); _tooltipShadow = tsh;
        }

        public TopSystemBarWindow(DesktopEngine engine, Action onOpenSettings, Action onConfigChanged)
        {
            _engine = engine;
            _onOpenSettings = onOpenSettings;
            _onConfigChanged = onConfigChanged;
            _activeInstance = this;

            _expectedPxX = 0;
            _expectedPxY = 0;
            _hasExpectedPx = false;

            WindowStartupLocation = WindowStartupLocation.Manual;
            WindowStyle = WindowStyle.None;
            AllowsTransparency = true;
            Background = Brushes.Transparent;
            ShowInTaskbar = false;
            ResizeMode = ResizeMode.NoResize;
            Topmost = false;
            ShowActivated = false;
            AllowDrop = true;

            UseLayoutRounding = true;
            SnapsToDevicePixels = true;
            TextOptions.SetTextFormattingMode(this, TextFormattingMode.Display);
            TextOptions.SetTextRenderingMode(this, TextRenderingMode.ClearType);
            RenderOptions.SetBitmapScalingMode(this, BitmapScalingMode.Fant);

            _rootCanvas = new Canvas { Background = Brushes.Transparent, ClipToBounds = false };

            _barRotateTransform = new RotateTransform(0.0);
            _barVisualHost = new Canvas
            {
                Background = Brushes.Transparent,
                ClipToBounds = false,
                RenderTransform = _barRotateTransform
            };
            Canvas.SetLeft(_barVisualHost, 0);
            Canvas.SetTop(_barVisualHost, 0);
            _rootCanvas.Children.Add(_barVisualHost);

            _pillTransformGroup.Children.Add(_pillScale);
            _pillTransformGroup.Children.Add(_pillTranslate);

            _hitStrip = new Border
            {
                Background = _hitStripBrush,
                CornerRadius = new CornerRadius(14),
                IsHitTestVisible = true,
                RenderTransformOrigin = new Point(0.5, 0.5),
                RenderTransform = _pillTransformGroup
            };
            _barVisualHost.Children.Add(_hitStrip);

            _innerRim = new Border
            {
                BorderThickness = new Thickness(0, 1, 0, 0),
                BorderBrush = _innerRimBrush,
                IsHitTestVisible = false
            };

            _pillShader = LiquidGlassShaderEffect.IsSupported ? new LiquidGlassShaderEffect() : null;
            _pillGlassRect = new System.Windows.Shapes.Rectangle
            {
                Fill = Brushes.White,
                IsHitTestVisible = false,
                SnapsToDevicePixels = false,
                Visibility = Visibility.Collapsed,
                Effect = _pillShader
            };
            var pillHost = new Grid();
            pillHost.Children.Add(_pillGlassRect);
            pillHost.Children.Add(_innerRim);

            _pillRestShadow = new DropShadowEffect
            {
                Color = Color.FromRgb(4, 10, 24),
                BlurRadius = 18,
                ShadowDepth = 4,
                Opacity = 0.42
            };
            _pillRestShadow.Freeze();
            _pillBackdrop = new Border
            {
                BorderThickness = new Thickness(1),
                IsHitTestVisible = false,
                RenderTransformOrigin = new Point(0.5, 0.5),
                RenderTransform = _pillTransformGroup,
                Effect = _pillRestShadow,
                Child = pillHost
            };
            _barVisualHost.Children.Add(_pillBackdrop);

            _itemsCanvas = new Canvas { Background = Brushes.Transparent, ClipToBounds = false };
            _barVisualHost.Children.Add(_itemsCanvas);

            // Floating dark pill tooltip bubble positioned cleanly outside rotation so text stays horizontal & crisp!
            _tooltipTranslate = new TranslateTransform();
            _tooltipContainer = new Grid
            {
                Visibility = Visibility.Collapsed,
                IsHitTestVisible = false,
                RenderTransform = _tooltipTranslate
            };
            Canvas.SetLeft(_tooltipContainer, 0);
            Canvas.SetTop(_tooltipContainer, 0);
            Panel.SetZIndex(_tooltipContainer, 500);
            var tipStack = new StackPanel { HorizontalAlignment = HorizontalAlignment.Center };
            _tooltipArrowUp = new Polygon
            {
                Points = new PointCollection(new[] { new Point(5, 0), new Point(10, 6), new Point(0, 6) }),
                Fill = _tooltipBgBrush,
                HorizontalAlignment = HorizontalAlignment.Center,
                Margin = new Thickness(0, 0, 0, -1)
            };
            var tipBorder = new Border
            {
                CornerRadius = new CornerRadius(7),
                Background = _tooltipBgBrush,
                BorderBrush = _tooltipBorderBrush,
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 4, 10, 4),
                Effect = _tooltipShadow
            };
            _tooltipText = new TextBlock
            {
                FontSize = 12,
                FontWeight = FontWeights.Medium,
                Foreground = Brushes.White
            };
            tipBorder.Child = _tooltipText;
            tipStack.Children.Add(_tooltipArrowUp);
            tipStack.Children.Add(tipBorder);
            _tooltipContainer.Children.Add(tipStack);
            _rootCanvas.Children.Add(_tooltipContainer);

            Content = _rootCanvas;

            SourceInitialized += OnSourceInitialized;
            Loaded += delegate { ApplyPosition(); };
            MouseEnter += OnBarMouseEnter;
            MouseMove += OnBarMouseMove;
            MouseLeave += OnBarMouseLeave;
            Closed += OnBarClosed;

            RebuildVisual();
        }

        private IntPtr _registeredHwnd;
        private int _expectedPxX;
        private int _expectedPxY;
        private bool _hasExpectedPx;

        private void OnSourceInitialized(object sender, EventArgs e)
        {
            IntPtr hwnd = new WindowInteropHelper(this).Handle;
            _registeredHwnd = hwnd;
            long ex = GetWindowLongPtr64(hwnd, GWL_EXSTYLE).ToInt64();
            ex = (ex | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) & ~WS_EX_APPWINDOW;
            SetWindowLongPtr64(hwnd, GWL_EXSTYLE, new IntPtr(ex));
            SetWindowLongPtr64(hwnd, GWLP_HWNDPARENT, IntPtr.Zero);
            Win32Desktop.RegisterDesktopOverlay(hwnd);

            HwndSource src = HwndSource.FromHwnd(hwnd);
            if (src != null)
            {
                src.AddHook(WndProcHook);
            }

            ApplyPosition();
            ApplyLayerMode();
        }

        private IntPtr WndProcHook(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
        {
            var cfg = _engine.Config.TopSystemBar;
            string mode = (cfg != null && !string.IsNullOrEmpty(cfg.LayerMode)) ? cfg.LayerMode : "desktop";
            bool lockDesktop = mode != "topmost";
            return Win32Desktop.HandleDesktopOverlayMessage(hwnd, msg, wParam, lParam, lockDesktop, ref handled);
        }

        public void ApplyLayerMode()
        {
            var cfg = _engine.Config.TopSystemBar;
            string mode = (cfg != null && !string.IsNullOrEmpty(cfg.LayerMode)) ? cfg.LayerMode : "desktop";

            IntPtr hwnd = new WindowInteropHelper(this).Handle;
            if (mode == "desktop")
            {
                Win32Desktop.RefreshShowDesktopMode();
                if (!Win32Desktop.IsShowDesktopMode) Topmost = false;
                _hiddenByFullscreen = false;
                if (hwnd != IntPtr.Zero)
                {
                    // NEVER bind cross-process GWLP_HWNDPARENT = Progman (prevents explorer.exe input-queue deadlocks!)
                    SetWindowLongPtr64(hwnd, GWLP_HWNDPARENT, IntPtr.Zero);
                    Win32Desktop.EnsureWindowAboveDesktop(hwnd);
                }
                if (Visibility != Visibility.Visible)
                    Visibility = Visibility.Visible;
            }
            else if (mode == "topmost")
            {
                _hiddenByFullscreen = false;
                if (hwnd != IntPtr.Zero)
                {
                    SetWindowLongPtr64(hwnd, GWLP_HWNDPARENT, IntPtr.Zero);
                    SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
                Topmost = true;
                if (Visibility != Visibility.Visible)
                    Visibility = Visibility.Visible;
            }
            else
            {
                Win32Desktop.RefreshShowDesktopMode();
                _hiddenByFullscreen = false;
                if (!Win32Desktop.IsShowDesktopMode) Topmost = false;
                if (hwnd != IntPtr.Zero)
                {
                    SetWindowLongPtr64(hwnd, GWLP_HWNDPARENT, IntPtr.Zero);
                    Win32Desktop.EnsureWindowAboveDesktop(hwnd);
                }
                if (Visibility != Visibility.Visible)
                    Visibility = Visibility.Visible;
            }
        }

        internal void CheckFullscreen(List<IntPtr> desktopLayerHandles)
        {
            var cfg = _engine.Config.TopSystemBar;
            if (cfg == null || !cfg.Enabled) return;
            string mode = !string.IsNullOrEmpty(cfg.LayerMode) ? cfg.LayerMode : "desktop";

            if (mode == "desktop")
            {
                if (_hiddenByFullscreen)
                {
                    _hiddenByFullscreen = false;
                    Visibility = Visibility.Visible;
                }
                VerifyAndFixPositionIfDrifted();
                IntPtr dh = new WindowInteropHelper(this).Handle;
                if (dh != IntPtr.Zero)
                {
                    if (desktopLayerHandles != null) desktopLayerHandles.Add(dh);
                    else Win32Desktop.EnsureWindowAboveDesktop(dh);
                }
                return;
            }
            if (mode != "smart")
            {
                if (_hiddenByFullscreen)
                {
                    _hiddenByFullscreen = false;
                    Visibility = Visibility.Visible;
                }
                VerifyAndFixPositionIfDrifted();
                return;
            }

            if (IsForegroundFullscreen())
            {
                if (Visibility != Visibility.Hidden) Visibility = Visibility.Hidden;
                _hiddenByFullscreen = true;
                return;
            }
            _hiddenByFullscreen = false;
            if (Visibility != Visibility.Visible) Visibility = Visibility.Visible;
            VerifyAndFixPositionIfDrifted();

            IntPtr hwnd = new WindowInteropHelper(this).Handle;
            if (hwnd != IntPtr.Zero)
            {
                if (desktopLayerHandles != null) desktopLayerHandles.Add(hwnd);
                else
                {
                    if (!Win32Desktop.IsShowDesktopMode && Topmost) Topmost = false;
                    Win32Desktop.EnsureWindowAboveDesktop(hwnd);
                }
            }
        }

        private bool IsAnyAppWindowOverlappingBar()
        {
            try
            {
                IntPtr self = new WindowInteropHelper(this).Handle;
                if (self == IntPtr.Zero) return false;
                RECT barRect;
                if (!GetWindowRect(self, out barRect)) return false;

                int visibleTop = barRect.Top + (int)Math.Floor(_visualRestTop);
                int visibleBottom = Math.Min(barRect.Bottom, barRect.Top + (int)Math.Ceiling(_baselineY + _refHeight + 12));
                IntPtr desktopHost = Win32Desktop.GetDesktopHostWindow();
                bool hit = false;

                EnumWindows(delegate(IntPtr hWnd, IntPtr lParam)
                {
                    if (desktopHost != IntPtr.Zero && hWnd == desktopHost) return false;
                    if (hWnd == self || !IsWindowVisible(hWnd) || IsIconic(hWnd)) return true;

                    int ex = GetWindowLong(hWnd, GWL_EXSTYLE);
                    if ((ex & WS_EX_TOOLWINDOW) != 0) return true;

                    int cloaked = 0;
                    if (DwmGetWindowAttribute(hWnd, DWMWA_CLOAKED, out cloaked, sizeof(int)) == 0 && cloaked != 0)
                        return true;

                    var sb = new StringBuilder(64);
                    GetClassNameW(hWnd, sb, sb.Capacity);
                    string cls = sb.ToString();
                    if (cls == "Progman" || cls == "WorkerW" || cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd" || cls == "Button")
                        return true;

                    if (IsZoomed(hWnd))
                    {
                        hit = true;
                        return false;
                    }

                    RECT r;
                    if (GetWindowRect(hWnd, out r))
                    {
                        if (r.Right > barRect.Left && r.Left < barRect.Right &&
                            r.Bottom > visibleTop && r.Top < visibleBottom)
                        {
                            hit = true;
                            return false;
                        }
                    }
                    return true;
                }, IntPtr.Zero);

                return hit;
            }
            catch { return false; }
        }

        private bool IsForegroundFullscreen()
        {
            IntPtr self = new WindowInteropHelper(this).Handle;
            return Win32Desktop.IsForegroundFullscreenOnAnyMonitor(self);
        }

        private List<NativeEntry> GetNativeEntries()
        {
            string userName = string.IsNullOrWhiteSpace(Environment.UserName) ? "用户文件夹" : Environment.UserName;
            string userProfile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            return new List<NativeEntry>
            {
                new NativeEntry
                {
                    Id = "thispc",
                    Label = "此电脑",
                    ShellPath = "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
                    FallbackStockIconId = 94,
                    LaunchTarget = "explorer.exe",
                    LaunchArgs = "shell:MyComputerFolder"
                },
                new NativeEntry
                {
                    Id = "user",
                    Label = userName,
                    ShellPath = "shell:::{59031a47-3f72-44a7-89c5-5595fe6b30ee}",
                    FallbackStockIconId = 123,
                    LaunchTarget = "explorer.exe",
                    LaunchArgs = "\"" + userProfile + "\""
                },
                new NativeEntry
                {
                    Id = "recycle",
                    Label = "回收站",
                    ShellPath = "shell:::{645FF040-5081-101B-9F08-00AA002F954E}",
                    FallbackStockIconId = 31,
                    LaunchTarget = "explorer.exe",
                    LaunchArgs = "shell:RecycleBinFolder",
                    IsRecycleBin = true
                },
                new NativeEntry
                {
                    Id = "control",
                    Label = "控制面板",
                    ShellPath = "shell:::{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}",
                    FallbackStockIconId = 106,
                    LaunchTarget = "control.exe",
                    LaunchArgs = ""
                },
                new NativeEntry
                {
                    Id = "network",
                    Label = "网络",
                    ShellPath = "shell:::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}",
                    FallbackStockIconId = 17,
                    LaunchTarget = "explorer.exe",
                    LaunchArgs = "shell:NetworkPlacesFolder"
                }
            };
        }
    }
}