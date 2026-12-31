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
    /// <summary>
    /// Native Winstep Nexus / macOS-style floating bottom Dock with:
    /// - True non-overlapping horizontal wave physics (neighbors glide smoothly apart when magnified!)
    /// - Rock-solid mirror reflection horizon with user-tunable opacity, height, and gap
    /// - Every visual & animation parameter customizable in real time (size, spacing, opacity, shadow, reflection, hover effect, speed, radius, lift, tooltip)
    /// - 0% idle CPU/GPU when mouse is away from the Dock
    /// </summary>
    public partial class DockBarWindow : Window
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
        private const uint SWP_NOSIZE = 0x0001;
        private const uint SWP_NOMOVE = 0x0002;
        private const uint SWP_NOZORDER = 0x0004;
        private const uint SWP_NOACTIVATE = 0x0010;
        private static readonly IntPtr HWND_NOTOPMOST = new IntPtr(-2);

        private const byte VK_LWIN = 0x5B;
        private const byte VK_SHIFT = 0x10;
        private const byte VK_TAB = 0x09;
        private const byte VK_D = 0x44;
        private const byte VK_R = 0x52;
        private const byte VK_S = 0x53;
        private const byte VK_V = 0x56;
        private const uint KEYEVENTF_KEYUP = 0x0002;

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
        private static extern IntPtr GetWindow(IntPtr hWnd, uint uCmd);

        private const uint GW_HWNDPREV = 3;

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr FindWindowW(string lpClassName, string lpWindowName);

        [StructLayout(LayoutKind.Sequential)]
        private struct INPUT
        {
            public uint type;
            public INPUTUNION u;
        }

        [StructLayout(LayoutKind.Explicit)]
        private struct INPUTUNION
        {
            [FieldOffset(0)] public MOUSEINPUT mi;
            [FieldOffset(0)] public KEYBDINPUT ki;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct MOUSEINPUT
        {
            public int dx;
            public int dy;
            public uint mouseData;
            public uint dwFlags;
            public uint time;
            public IntPtr dwExtraInfo;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct KEYBDINPUT
        {
            public ushort wVk;
            public ushort wScan;
            public uint dwFlags;
            public uint time;
            public IntPtr dwExtraInfo;
        }

        private const uint INPUT_KEYBOARD = 1;

        [DllImport("user32.dll", SetLastError = true)]
        private static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);

        [DllImport("user32.dll")]
        private static extern bool LockWorkStation();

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

        [DllImport("dwmapi.dll")]
        private static extern int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out int pvAttribute, int cbAttribute);

        private const int DWMWA_CLOAKED = 14;

        [StructLayout(LayoutKind.Sequential)]
        private struct POINT
        {
            public int X;
            public int Y;
        }

        [DllImport("user32.dll")]
        private static extern bool GetCursorPos(out POINT lpPoint);

        [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
        private static extern uint SHEmptyRecycleBinW(IntPtr hwnd, string pszRootPath, uint dwFlags);

        private class DockSlot
        {
            public DockItemConfig Config;
            public bool IsSeparator;
            public FrameworkElement MainHost;
            public ScaleTransform MainScale;
            public TranslateTransform MainTranslate;
            public DropShadowEffect MainShadow;
            public Canvas RefHost;
            public ScaleTransform RefScale;
            public TranslateTransform RefTranslate;
            public double CurrentScale = 1.0;
            public double TargetScale = 1.0;
            public double CurrentLift = 0.0;
            public double TargetLift = 0.0;
            public double RestCenterX;
            public double RestCenterY;
            public double LiveCenterX;
            public double LiveCenterY;
            public double RestLeft;
            public double RestTop;
            public int LastMainZ = int.MinValue;
            public int LastRefZ = int.MinValue;
            public bool LastGlowActive;
            public Ellipse RunningDot;
            public string ExecutableName;
        }

        private static DockBarWindow _activeInstance;
        internal static readonly BitmapCache _sharedIconCache = ImageResources.DockIcons;

        private readonly DesktopEngine _engine;
        private readonly Action _onOpenSettings;
        private readonly Action _onConfigChanged;
        private readonly Action _onSyncZoneFrames;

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
        private readonly System.Windows.Shapes.Rectangle _pillGlassRect;
        private readonly LiquidGlassShaderEffect _pillShader;
        private bool _pillGpuSubscribed;
        private bool _pillGpuEnabled;
        private readonly Canvas _itemsCanvas;
        private readonly Grid _tooltipContainer;
        private readonly TranslateTransform _tooltipTranslate;
        private readonly TextBlock _tooltipText;
        private readonly Polygon _tooltipArrowDown;
        private readonly List<DockSlot> _slots = new List<DockSlot>();

        private bool _isVertical;
        private double _tiltDeg;
        private double _allocatedTiltDeg;
        private double _rotCenterX;
        private double _rotCenterY;
        private int _baseSize = 46;
        private int _iconGap = 12;
        private int _refHeight = 20;
        private int _refGap = 0;
        private double _baselineX = 60;
        private double _baselineY = 120;
        private double _visualRestBottom = 140;
        private double _winW = 800;
        private double _winH = 160;
        private double _dpiX = 1.0;
        private double _dpiY = 1.0;
        private double _lastLiveTotalSpan = -1;
        private double _tooltipW;
        private double _tooltipH;
        private double _tooltipLiveX;
        private double _tooltipLiveY;
        private bool _tooltipPositioned;

        private bool _mouseInside;
        private double _mouseAxis;
        private double _smoothMouseAxis;
        private bool _hasSmoothMouse;
        private int _hoveredIndex = -1;
        private bool _isRenderingHooked;
        private readonly Stopwatch _frameClock = new Stopwatch();
        private long _lastFrameTicks;

        private bool _hiddenByFullscreen;
        private long _lastAutoHideProbeTicks;
        private bool _cachedSysAutoHide;
        private int _liquidRefreshSeq;
        private string _lastDockConfigSig;
        private bool _isClosed;
        private int _runningProbeInFlight;
        private int _runningProbeDirty;

        public DockBarWindow(DesktopEngine engine, Action onOpenSettings, Action onConfigChanged, Action onSyncZoneFrames)
        {
            _engine = engine;
            _onOpenSettings = onOpenSettings;
            _onConfigChanged = onConfigChanged;
            _onSyncZoneFrames = onSyncZoneFrames;
            _activeInstance = this;

            WindowStyle = WindowStyle.None;
            AllowsTransparency = true;
            Background = Brushes.Transparent;
            ShowInTaskbar = false;
            ShowActivated = false;
            ResizeMode = ResizeMode.NoResize;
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

            // Invisible 1/255-alpha hit-capture strip strictly behind the icon+reflection band so Win32 WS_EX_LAYERED
            // never fires false WM_MOUSELEAVE drop-outs when sweeping fast across transparent gaps between icons!
            _hitStrip = new Border
            {
                Background = new SolidColorBrush(Color.FromArgb(1, 0, 0, 0)),
                CornerRadius = new CornerRadius(14),
                IsHitTestVisible = true,
                RenderTransformOrigin = new Point(0.5, 0.5),
                RenderTransform = _pillTransformGroup
            };
            _barVisualHost.Children.Add(_hitStrip);

            _pillShader = LiquidGlassShaderEffect.IsSupported ? new LiquidGlassShaderEffect() : null;
            _pillGlassRect = new System.Windows.Shapes.Rectangle
            {
                Fill = Brushes.White,
                IsHitTestVisible = false,
                SnapsToDevicePixels = false,
                Visibility = Visibility.Collapsed,
                Effect = _pillShader
            };
            _pillBackdrop = new Border
            {
                BorderThickness = new Thickness(1),
                IsHitTestVisible = false,
                RenderTransformOrigin = new Point(0.5, 0.5),
                RenderTransform = _pillTransformGroup,
                Child = _pillGlassRect
            };
            _barVisualHost.Children.Add(_pillBackdrop);

            _itemsCanvas = new Canvas { Background = Brushes.Transparent, ClipToBounds = false };
            _barVisualHost.Children.Add(_itemsCanvas);

            // Floating Nexus-style dark pill tooltip bubble with downward pointer triangle (GPU-translated, zero UpdateLayout!)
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
            var tipBorder = new Border
            {
                CornerRadius = new CornerRadius(7),
                Background = new SolidColorBrush(Color.FromArgb(220, 32, 37, 46)),
                BorderBrush = new SolidColorBrush(Color.FromArgb(95, 255, 255, 255)),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 4, 10, 4),
                Effect = new DropShadowEffect { Color = Colors.Black, BlurRadius = 10, ShadowDepth = 2, Opacity = 0.55 }
            };
            _tooltipText = new TextBlock
            {
                FontSize = 12,
                FontWeight = FontWeights.Medium,
                Foreground = Brushes.White
            };
            tipBorder.Child = _tooltipText;
            _tooltipArrowDown = new Polygon
            {
                Points = new PointCollection(new[] { new Point(0, 0), new Point(10, 0), new Point(5, 6) }),
                Fill = new SolidColorBrush(Color.FromArgb(220, 32, 37, 46)),
                HorizontalAlignment = HorizontalAlignment.Center,
                Margin = new Thickness(0, -1, 0, 0)
            };
            tipStack.Children.Add(tipBorder);
            tipStack.Children.Add(_tooltipArrowDown);
            _tooltipContainer.Children.Add(tipStack);
            _rootCanvas.Children.Add(_tooltipContainer);

            Content = _rootCanvas;

            SourceInitialized += OnSourceInitialized;
            MouseMove += OnDockMouseMove;
            MouseEnter += OnDockMouseEnter;
            MouseLeave += OnDockMouseLeave;
            DragOver += OnDockDragOver;
            Drop += OnDockDrop;
            Closed += OnDockClosed;


            RebuildDock();
        }

        private IntPtr _registeredHwnd;

        private void OnSourceInitialized(object sender, EventArgs e)
        {
            IntPtr hwnd = new WindowInteropHelper(this).Handle;
            _registeredHwnd = hwnd;
            long ex = GetWindowLongPtr64(hwnd, GWL_EXSTYLE).ToInt64();
            ex = (ex | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) & ~WS_EX_APPWINDOW;
            SetWindowLongPtr64(hwnd, GWL_EXSTYLE, new IntPtr(ex));
            Win32Desktop.RegisterDesktopOverlay(hwnd);

            ApplyLayerMode();

            HwndSource src = HwndSource.FromHwnd(hwnd);
            if (src != null)
            {
                src.AddHook(WndProcHook);
            }

            // Pre-warm Control Center hardware probes once off-thread
            SystemControlInterop.WarmupControlProbeCacheAsync();
        }

        private IntPtr WndProcHook(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
        {
            var cfg = _engine.Config.Dock;
            string mode = (cfg != null && !string.IsNullOrEmpty(cfg.LayerMode)) ? cfg.LayerMode : "desktop";
            bool lockDesktop = mode != "topmost";
            return Win32Desktop.HandleDesktopOverlayMessage(hwnd, msg, wParam, lParam, lockDesktop, ref handled);
        }

        public void ApplyLayerMode()
        {
            var cfg = _engine.Config.Dock;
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
                if (hwnd != IntPtr.Zero)
                {
                    POINT pt = new POINT();
                    IntPtr trayHwnd;
                    bool slidOut, conflict;
                    ShouldYieldToAutoHideTaskbar(pt, out trayHwnd, out slidOut, out conflict);
                    if ((slidOut || conflict) && trayHwnd != IntPtr.Zero)
                        EnsureBelowTrayInTopmostMode(hwnd, trayHwnd);
                }
            }
            else
            {
                // "smart": automatically yields below any overlapping/maximized app window (File Explorer, Chrome, etc.),
                // and stays cleanly visible on the Desktop (including during Windows "Show Desktop")!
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
            var cfg = _engine.Config.Dock;
            if (cfg == null || !cfg.Enabled) return;
            string mode = !string.IsNullOrEmpty(cfg.LayerMode) ? cfg.LayerMode : "desktop";

            if (mode == "desktop")
            {
                if (_hiddenByFullscreen)
                {
                    _hiddenByFullscreen = false;
                    Visibility = Visibility.Visible;
                }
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
                if (mode == "topmost")
                {
                    IntPtr dh = new WindowInteropHelper(this).Handle;
                    if (dh != IntPtr.Zero)
                    {
                        POINT pt = new POINT();
                        IntPtr trayHwnd;
                        bool slidOut, conflict;
                        ShouldYieldToAutoHideTaskbar(pt, out trayHwnd, out slidOut, out conflict);
                        if ((slidOut || conflict) && trayHwnd != IntPtr.Zero)
                            EnsureBelowTrayInTopmostMode(dh, trayHwnd);
                    }
                }
                return;
            }

            // Smart dodge: hide cleanly if foreground is exclusive fullscreen; otherwise stay cleanly in Desktop layer
            // (strictly below normal app windows, synced in the single unified EnumWindows pass!).
            if (IsForegroundFullscreen())
            {
                if (Visibility != Visibility.Hidden) Visibility = Visibility.Hidden;
                _hiddenByFullscreen = true;
                return;
            }
            _hiddenByFullscreen = false;
            if (Visibility != Visibility.Visible) Visibility = Visibility.Visible;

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

        private bool IsAnyAppWindowOverlappingDock()
        {
            try
            {
                IntPtr self = new WindowInteropHelper(this).Handle;
                if (self == IntPtr.Zero) return false;
                RECT dockRect;
                if (!GetWindowRect(self, out dockRect)) return false;

                // Shrink vertically to the actual visible icon strip (exclude transparent hover-headroom at the top of the Dock window!)
                int visibleTop = _isVertical ? dockRect.Top : Math.Max(dockRect.Top, dockRect.Bottom - (_baseSize + _refHeight + 28));
                IntPtr desktopHost = Win32Desktop.GetDesktopHostWindow();
                bool hit = false;

                EnumWindows(delegate(IntPtr hWnd, IntPtr lParam)
                {
                    if (desktopHost != IntPtr.Zero && hWnd == desktopHost) return false;
                    if (hWnd == self || !IsWindowVisible(hWnd) || IsIconic(hWnd)) return true;

                    int ex = GetWindowLong(hWnd, GWL_EXSTYLE);
                    if ((ex & WS_EX_TOOLWINDOW) != 0) return true;

                    // Skip Windows 10/11 cloaked UWP background frames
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
                        if (r.Right > dockRect.Left && r.Left < dockRect.Right &&
                            r.Bottom > visibleTop && r.Top < dockRect.Bottom)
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

        private List<DockItemConfig> BuildEffectiveDockItems(DockBarConfig cfg)
        {
            var list = new List<DockItemConfig>();
            if (cfg == null) return list;

            bool hasLaunchpad = cfg.Items != null && cfg.Items.Any(it => it.Kind == "sys" && it.Target == "launchpad");
            if (cfg.ShowLaunchpadButton && !hasLaunchpad)
            {
                list.Add(new DockItemConfig { Kind = "sys", Target = "launchpad", Label = "启动台" });
            }

            var pinnedExeNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var availableItems = DesktopEngine.FilterAvailableDockItems(cfg.Items);
            for (int i = 0; i < availableItems.Count; i++)
            {
                var it = availableItems[i];
                list.Add(it);
                if (it.Kind == "app" && !string.IsNullOrEmpty(it.Target))
                {
                    string ex = RunningAppLinker.ResolveExecutableName(it.Target);
                    if (!string.IsNullOrEmpty(ex)) pinnedExeNames.Add(ex);
                }
            }

            if (cfg.ShowRunningAppsSection)
            {
                try
                {
                    var running = RunningAppLinker.SnapshotVisibleAppsDetailed();
                    var extra = new List<RunningAppLinker.RunningAppEntry>();
                    for (int i = 0; i < running.Count && extra.Count < 5; i++)
                    {
                        if (!pinnedExeNames.Contains(running[i].ExeName))
                            extra.Add(running[i]);
                    }
                    if (extra.Count > 0)
                    {
                        list.Add(new DockItemConfig { Kind = "separator", Label = "分隔线" });
                        for (int i = 0; i < extra.Count; i++)
                        {
                            list.Add(new DockItemConfig
                            {
                                Kind = "app",
                                Target = extra[i].ExePath,
                                Label = extra[i].ExeName
                            });
                        }
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("DockBarWindow.BuildEffectiveDockItems", diagEx); }
            }

            bool hasCc = cfg.Items != null && cfg.Items.Any(it => it.Kind == "sys" && it.Target == "control_center");
            if (cfg.ShowControlCenterButton && !hasCc)
            {
                list.Add(new DockItemConfig { Kind = "separator", Label = "分隔线" });
                list.Add(new DockItemConfig { Kind = "sys", Target = "control_center", Label = "控制中心" });
            }

            return list;
        }

        private List<DockItemConfig> _effectiveItems = new List<DockItemConfig>();

        internal static void ComputeEffectiveDockMetrics(
            DockBarConfig cfg, List<DockItemConfig> items, double screenDipW, double screenDipH,
            out int effIconSize, out int effIconGap, out double restSpan)
        {
            bool isVert = cfg != null && string.Equals(cfg.Orientation, "vertical", StringComparison.OrdinalIgnoreCase);
            string style = (cfg != null && !string.IsNullOrEmpty(cfg.Style)) ? cfg.Style : "reflection";
            bool isPill = (NormalizeDockSkin(style) != "reflection");
            int iconSz = Math.Max(28, Math.Min(80, cfg != null ? cfg.IconSize : 52));
            int iconGap = Math.Max(2, Math.Min(36, cfg != null ? cfg.IconSpacing : 12));

            double rawSpan = 0.0;
            if (items != null)
            {
                for (int i = 0; i < items.Count; i++)
                    rawSpan += (items[i].Kind == "separator") ? (1.0 + iconGap * 1.4) : (iconSz + iconGap);
            }

            // Auto-fit gracefully when many icons are stacked vertically (or horizontally) so NO icon is ever clipped at screen edges!
            double maxSafeSpan = isVert
                ? Math.Max(140.0, screenDipH - (isPill ? 96.0 : 72.0))
                : Math.Max(200.0, screenDipW - (isPill ? 72.0 : 48.0));

            if (items != null && items.Count > 0 && rawSpan > maxSafeSpan && rawSpan > 1.0)
            {
                double ratio = maxSafeSpan / rawSpan;
                iconSz = Math.Max(16, (int)Math.Floor(iconSz * ratio));
                iconGap = Math.Max(2, (int)Math.Floor(iconGap * ratio));
                rawSpan = 0.0;
                for (int i = 0; i < items.Count; i++)
                    rawSpan += (items[i].Kind == "separator") ? (1.0 + iconGap * 1.4) : (iconSz + iconGap);
                while (rawSpan > maxSafeSpan && (iconSz > 16 || iconGap > 2))
                {
                    if (iconGap > 2) iconGap--;
                    else iconSz--;
                    rawSpan = 0.0;
                    for (int i = 0; i < items.Count; i++)
                        rawSpan += (items[i].Kind == "separator") ? (1.0 + iconGap * 1.4) : (iconSz + iconGap);
                }
            }

            effIconSize = iconSz;
            effIconGap = iconGap;
            restSpan = rawSpan;
        }

        public void RebuildDock()
        {
            var cfg = _engine.Config.Dock ?? new DockBarConfig();
            if (cfg.Items == null || cfg.Items.Count == 0)
            {
                cfg.Items = _engine.CreateDefaultDockItems();
            }

            var m = Win32Desktop.GetFastScreenMetrics();
            _dpiX = m.DpiScaleX > 0.1 ? m.DpiScaleX : 1.0;
            _dpiY = m.DpiScaleY > 0.1 ? m.DpiScaleY : 1.0;
            double screenDipW = m.ScreenW / _dpiX;
            double screenDipH = m.ScreenH / _dpiY;

            string rawStyle = string.IsNullOrEmpty(cfg.Style) ? "liquid" : cfg.Style;
            string style = NormalizeDockSkin(rawStyle);
            _isVertical = string.Equals(cfg.Orientation, "vertical", StringComparison.OrdinalIgnoreCase);
            _tiltDeg = Math.Max(-45.0, Math.Min(45.0, cfg.TiltAngleDeg));

            _effectiveItems = BuildEffectiveDockItems(cfg);
            double restSpan;
            ComputeEffectiveDockMetrics(cfg, _effectiveItems, screenDipW, screenDipH, out _baseSize, out _iconGap, out restSpan);
            double hoverScale = Math.Max(1.0, Math.Min(1.80, cfg.HoverScale));
            double hoverRadius = Math.Max(1.0, Math.Min(4.5, cfg.HoverRadius));
            int hoverLift = Math.Max(0, Math.Min(26, cfg.HoverLiftPx));
            double dockOpacity = Math.Max(0.30, Math.Min(1.0, cfg.DockOpacity));
            double shadowOpacity = Math.Max(0.0, Math.Min(1.0, cfg.IconShadowOpacity));

            bool showRef = !_isVertical && cfg.ShowReflection && style == "reflection";
            double refRatio = Math.Max(0.15, Math.Min(1.00, cfg.ReflectionHeightRatio));
            double refOpacity = Math.Max(0.10, Math.Min(1.0, cfg.ReflectionOpacity));
            _refHeight = showRef ? (int)Math.Round(_baseSize * refRatio) : 0;
            _refGap = showRef ? Math.Max(-4, Math.Min(14, cfg.ReflectionGapPx)) : 0;

            _tooltipText.FontSize = Math.Max(10, Math.Min(16, cfg.TooltipFontSize));
            if (_tooltipArrowDown != null) _tooltipArrowDown.Visibility = (_isVertical || Math.Abs(_tiltDeg) > 1.0) ? Visibility.Collapsed : Visibility.Visible;
            _itemsCanvas.Opacity = dockOpacity;
            _pillBackdrop.Opacity = dockOpacity;

            _itemsCanvas.Children.Clear();
            _slots.Clear();
            _hoveredIndex = -1;
            _tooltipPositioned = false;
            _tooltipContainer.Visibility = Visibility.Collapsed;

            double extraWave = (cfg.HoverEffect == "magnify")
                ? _baseSize * (hoverScale - 1.0) * (hoverRadius * 1.35 + 1.2)
                : 0;

            double maxIconScale = (cfg.HoverEffect == "magnify") ? hoverScale : ((cfg.HoverEffect == "bounce") ? 1.12 : 1.0);
            double absTilt = Math.Abs(_tiltDeg);
            _allocatedTiltDeg = (absTilt < 0.1) ? 0.0 : (absTilt <= 25.0 ? 25.0 : 45.0);
            double rad = _allocatedTiltDeg * Math.PI / 180.0;
            double sinA = Math.Sin(rad);
            double cosA = Math.Cos(rad);

            bool isPillStyle = (style != "reflection");
            if (_isVertical)
            {
                double visualBarW = _baseSize + (isPillStyle ? 16.0 : 4.0);
                double visualBarH = restSpan + (isPillStyle ? 30.0 : 8.0);
                double maxSpan = restSpan + extraWave + 40;
                double rotW = visualBarW * cosA + maxSpan * sinA;
                double rotH = visualBarW * sinA + maxSpan * cosA;
                _winW = Math.Min(screenDipW - 8, Math.Max(280, Math.Ceiling(rotW + _baseSize * maxIconScale + 180)));
                _winH = Math.Min(screenDipH, Math.Max(200, Math.Ceiling(Math.Max(visualBarH + 40, rotH + 64))));
                _baselineX = _winW / 2.0;
                _baselineY = _winH / 2.0;
                _rotCenterX = _baselineX;
                _rotCenterY = _baselineY;
                _visualRestBottom = (_winH + visualBarH) / 2.0;
            }
            else
            {
                double visualBarW = restSpan + (isPillStyle ? 32.0 : 8.0);
                double maxIconH = _baseSize * maxIconScale + hoverLift;
                double maxRefH = showRef ? (_refHeight * Math.Min(1.25, maxIconScale)) : 0;
                double tiltExtraH = Math.Ceiling((visualBarW * 0.5) * sinA);
                double topHeadroom = Math.Ceiling(44 + (maxIconH - _baseSize) + tiltExtraH);
                _winW = Math.Min(screenDipW - 12, Math.Max(200, Math.Ceiling(restSpan + extraWave + 64)));
                _baselineX = _winW / 2.0;
                _baselineY = topHeadroom + _baseSize;
                _rotCenterX = _baselineX;
                _rotCenterY = _baselineY - _baseSize / 2.0;
                _visualRestBottom = _baselineY + (showRef ? (_refHeight + Math.Max(0, _refGap)) : 0.0) + (isPillStyle ? 11.0 : 0.0);
                _winH = Math.Min(screenDipH - 8, Math.Ceiling(_baselineY + Math.Max(0, _refGap) + maxRefH + tiltExtraH + (isPillStyle ? 34 : 14)));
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

            // Build slots onto _itemsCanvas (anchored once at resting coordinates; animated purely via GPU RenderTransform!)
            double restCursorX = (_winW - restSpan) / 2.0;
            double restCursorY = (_winH - restSpan) / 2.0;
            for (int i = 0; i < _effectiveItems.Count; i++)
            {
                var item = _effectiveItems[i];
                int idx = i;

                if (item.Kind == "separator")
                {
                    var sepTranslate = new TranslateTransform();
                    double adv = 1 + _iconGap * 1.4;
                    var sep = new Border
                    {
                        Width = _isVertical ? (_baseSize * 0.70) : 1,
                        Height = _isVertical ? 1 : (_baseSize * 0.70),
                        Background = new SolidColorBrush(Color.FromArgb(100, 255, 255, 255)),
                        IsHitTestVisible = false,
                        RenderTransform = sepTranslate
                    };
                    double sepCX = _isVertical ? _baselineX : (restCursorX + adv / 2.0);
                    double sepCY = _isVertical ? (restCursorY + adv / 2.0) : (_baselineY - _baseSize * 0.50);
                    double sepL = Math.Round(_isVertical ? (_baselineX - _baseSize * 0.35) : (sepCX - 0.5));
                    double sepT = Math.Round(_isVertical ? (sepCY - 0.5) : (_baselineY - _baseSize * 0.85));
                    Canvas.SetLeft(sep, sepL);
                    Canvas.SetTop(sep, sepT);
                    _itemsCanvas.Children.Add(sep);
                    _slots.Add(new DockSlot
                    {
                        Config = item,
                        IsSeparator = true,
                        MainHost = sep,
                        MainTranslate = sepTranslate,
                        RestCenterX = sepCX,
                        RestCenterY = sepCY,
                        LiveCenterX = sepCX,
                        LiveCenterY = sepCY,
                        RestLeft = sepL,
                        RestTop = sepT
                    });
                    restCursorX += adv;
                    restCursorY += adv;
                    continue;
                }

                double slotAdv = _baseSize + _iconGap;
                double restCenterX = _isVertical ? _baselineX : (restCursorX + slotAdv / 2.0);
                double restCenterY = _isVertical ? (restCursorY + slotAdv / 2.0) : (_baselineY - _baseSize / 2.0);
                double restLeft = Math.Round(restCenterX - _baseSize / 2.0);
                double restTop = Math.Round(_isVertical ? (restCenterY - _baseSize / 2.0) : (_baselineY - _baseSize));

                // Reflection placed FIRST (lower z-order), GPU-cached once so BlurEffect + OpacityMask NEVER re-rasterize per frame!
                Canvas refBox = null;
                ScaleTransform refScale = null;
                TranslateTransform refTranslate = null;
                if (showRef)
                {
                    FrameworkElement refVisual = CreateIconElement(item, _baseSize);
                    refVisual.Width = _baseSize;
                    refVisual.Height = _baseSize;
                    refVisual.RenderTransformOrigin = new Point(0.5, 0.5);
                    refVisual.RenderTransform = new ScaleTransform(1, -1);

                    double blurRadius = Math.Max(0.0, Math.Min(8.0, cfg.ReflectionBlur));
                    if (blurRadius > 0.1)
                    {
                        refVisual.Effect = new BlurEffect { Radius = blurRadius, KernelType = KernelType.Gaussian };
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
                    Canvas.SetLeft(refVisual, 0);
                    Canvas.SetTop(refVisual, 0);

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

                    refBox.Children.Add(refVisual);
                    Canvas.SetLeft(refBox, restLeft);
                    Canvas.SetTop(refBox, Math.Round(_baselineY + _refGap));
                    Panel.SetZIndex(refBox, 20);
                    _itemsCanvas.Children.Add(refBox);
                }

                var mainScale = new ScaleTransform(1.0, 1.0);
                var mainTranslate = new TranslateTransform(0.0, 0.0);
                var mainTransformGroup = new TransformGroup();
                mainTransformGroup.Children.Add(mainScale);
                mainTransformGroup.Children.Add(mainTranslate);

                DropShadowEffect shadow = null;
                FrameworkElement shadowBackdrop = null;
                if (shadowOpacity > 0.05 || cfg.HoverEffect == "glow")
                {
                    shadow = new DropShadowEffect
                    {
                        Color = Colors.Black,
                        BlurRadius = 6,
                        ShadowDepth = 2,
                        Opacity = shadowOpacity * 0.75
                    };
                    shadowBackdrop = CreateIconElement(item, _baseSize);
                    shadowBackdrop.Width = _baseSize;
                    shadowBackdrop.Height = _baseSize;
                    shadowBackdrop.IsHitTestVisible = false;
                    shadowBackdrop.Effect = shadow;
                }
                FrameworkElement mainVisual = CreateIconElement(item, _baseSize);
                mainVisual.Width = _baseSize;
                mainVisual.Height = _baseSize;

                var mainHost = new Grid
                {
                    Width = _baseSize,
                    Height = _baseSize,
                    Background = Brushes.Transparent,
                    Cursor = Cursors.Hand,
                    UseLayoutRounding = true,
                    SnapsToDevicePixels = true,
                    RenderTransformOrigin = _isVertical ? new Point(0.5, 0.5) : new Point(0.5, 1.0),
                    RenderTransform = mainTransformGroup
                };
                if (shadowBackdrop != null) mainHost.Children.Add(shadowBackdrop);
                mainHost.Children.Add(mainVisual);

                Ellipse runningDot = null;
                string exeName = "";
                if (item.Kind == "app" && !string.IsNullOrEmpty(item.Target))
                {
                    exeName = RunningAppLinker.ResolveExecutableName(item.Target);
                    runningDot = new Ellipse
                    {
                        Width = 4.5,
                        Height = 4.5,
                        Fill = UiTheme.BrushHex("#7C9BFF", 245),
                        HorizontalAlignment = HorizontalAlignment.Center,
                        VerticalAlignment = VerticalAlignment.Bottom,
                        Margin = new Thickness(0, 0, 0, -5),
                        Visibility = Visibility.Collapsed,
                        IsHitTestVisible = false
                    };
                    mainHost.Children.Add(runningDot);
                }

                Canvas.SetLeft(mainHost, restLeft);
                Canvas.SetTop(mainHost, restTop);
                Panel.SetZIndex(mainHost, 200);

                mainHost.MouseLeftButtonUp += delegate(object s, MouseButtonEventArgs ev)
                {
                    ev.Handled = true;
                    ExecuteDockItem(item, false);
                };
                mainHost.MouseUp += delegate(object s, MouseButtonEventArgs ev)
                {
                    if (ev.ChangedButton == MouseButton.Middle && item.Kind == "app")
                    {
                        ev.Handled = true;
                        ExecuteDockItem(item, true);
                    }
                };
                mainHost.MouseRightButtonUp += delegate(object s, MouseButtonEventArgs ev)
                {
                    ev.Handled = true;
                    ShowSlotContextMenu(item, idx, mainHost);
                };

                _itemsCanvas.Children.Add(mainHost);

                _slots.Add(new DockSlot
                {
                    Config = item,
                    IsSeparator = false,
                    MainHost = mainHost,
                    MainScale = mainScale,
                    MainTranslate = mainTranslate,
                    MainShadow = shadow,
                    RefHost = refBox,
                    RefScale = refScale,
                    RefTranslate = refTranslate,
                    RestCenterX = restCenterX,
                    RestCenterY = restCenterY,
                    LiveCenterX = restCenterX,
                    LiveCenterY = restCenterY,
                    RestLeft = restLeft,
                    RestTop = restTop,
                    LastMainZ = 200,
                    LastRefZ = 20,
                    RunningDot = runningDot,
                    ExecutableName = exeName
                });
                restCursorX += slotAdv;
                restCursorY += slotAdv;
            }

            // Style optical glass capsule (liquid / aurora / obsidian / crystal) or native reflection
            if (isPillStyle)
            {
                _pillBackdrop.Visibility = Visibility.Visible;
                var lg = style == "obsidian"
                    ? new LinearGradientBrush(Color.FromArgb(172, 16, 18, 26), Color.FromArgb(196, 8, 10, 16), 90)
                    : (style == "aurora"
                        ? new LinearGradientBrush(Color.FromArgb(46, 125, 211, 252), Color.FromArgb(48, 139, 92, 246), 45)
                        : new LinearGradientBrush(Color.FromArgb(44, 255, 255, 255), Color.FromArgb(48, 10, 14, 22), 90));
                lg.Freeze();
                _pillBackdrop.Background = lg;
                _pillBackdrop.BorderBrush = LiquidGlassChrome.BuildCrystalRimBrush(style == "obsidian" ? 0.78 : 1.0);
                _pillBackdrop.BorderThickness = new Thickness(1.25);
                _pillBackdrop.CornerRadius = new CornerRadius(Math.Max(22, cfg.BackdropRadius));
                var sh = new DropShadowEffect { Color = Colors.Black, BlurRadius = 24, ShadowDepth = 6, Direction = 270, Opacity = style == "obsidian" ? 0.44 : 0.36 };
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

            _lastDockConfigSig = ComputeDockConfigSig(cfg);
            LayoutSlotsFrame();
            ApplyPosition();
            ApplyLayerMode();
            RefreshLiquidGlassBackdrop();
            RefreshRunningIndicators();
        }

    }
}
