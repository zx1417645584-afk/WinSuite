using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Effects;
using System.Windows.Shapes;
using System.Windows.Threading;

namespace DeskPilot
{
    /// <summary>
    /// Global single reusable 24px-high transparent drag handle sitting over whichever desktop zone's title bar
    /// the cursor is hovering. Eliminates 5 redundant transparent WPF HWNDs while keeping VSync-paced
    /// CompositionTarget.Rendering + atomic Win32 DeferWindowPos + 145ms CubicEase landing glide.
    /// </summary>
    internal partial class ZoneDragHandleWindow : Window
    {
        [StructLayout(LayoutKind.Sequential)]
        private struct POINT
        {
            public int X;
            public int Y;
        }

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool GetCursorPos(out POINT lpPoint);

        [LibraryImport("user32.dll")]
        private static partial IntPtr BeginDeferWindowPos(int nNumWindows);

        [LibraryImport("user32.dll")]
        private static partial IntPtr DeferWindowPos(
            IntPtr hWinPosInfo, IntPtr hWnd, IntPtr hWndInsertAfter,
            int x, int y, int cx, int cy, uint uFlags);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool EndDeferWindowPos(IntPtr hWinPosInfo);

        private const uint SWP_NOSIZE = 0x0001;
        private const uint SWP_NOZORDER = 0x0004;
        private const uint SWP_NOACTIVATE = 0x0010;

        private static readonly List<ZoneFrameWindow> _frames = new List<ZoneFrameWindow>();
        private static ZoneDragHandleWindow _sharedInstance;
        private static DispatcherTimer _hoverProbeTimer;
        private static bool _globalSuspended;
        private static POINT _lastProbeCursor;
        private static int _interactingCount;

        private readonly Border _pill;
        private ZoneFrameWindow _frame;
        private DesktopZoneConfig _zone;
        private DesktopMetrics _metrics;
        private Action<string> _onDragCommitted;
        private bool _mouseDown;
        private bool _dragging;
        private bool _renderingHooked;
        private bool _snapping;
        private POINT _startCursor;
        private POINT _latestCursor;
        private int _lastAppliedDx;
        private int _lastAppliedDy;
        private int _startCol;
        private int _startRow;
        private int _previewCol;
        private int _previewRow;
        private double _startFrameLeftPx;
        private double _startFrameTopPx;
        private double _startHandleLeftPx;
        private double _startHandleTopPx;
        private double _curFrameLeftPx;
        private double _curFrameTopPx;
        private double _curHandleLeftPx;
        private double _curHandleTopPx;
        private IntPtr _frameHwnd;
        private IntPtr _handleHwnd;
        private bool _countedAsInteracting;

        private static readonly Brush _pillRestBg;
        private static readonly Brush _pillHoverBg;
        private static readonly Brush _pillHoverBorder;
        private static readonly Brush _pillDragBg;
        private static readonly Brush _pillDragBorder;

        static ZoneDragHandleWindow()
        {
            var r = new SolidColorBrush(Color.FromArgb(2, 0, 0, 0)); r.Freeze(); _pillRestBg = r;
            var hb = new SolidColorBrush(Color.FromArgb(68, 15, 23, 42)); hb.Freeze(); _pillHoverBg = hb;
            var hbr = new SolidColorBrush(Color.FromArgb(120, 255, 255, 255)); hbr.Freeze(); _pillHoverBorder = hbr;
            var db = new SolidColorBrush(Color.FromArgb(125, 14, 116, 144)); db.Freeze(); _pillDragBg = db;
            var dbr = new SolidColorBrush(Color.FromArgb(215, 125, 211, 252)); dbr.Freeze(); _pillDragBorder = dbr;
        }

        public static bool AnyInteracting
        {
            get { return Thread.VolatileRead(ref _interactingCount) > 0; }
        }

        internal static int ActiveInstanceCount
        {
            get { return _sharedInstance != null ? 1 : 0; }
        }

        internal static void RegisterFrame(ZoneFrameWindow frame)
        {
            if (frame == null) return;
            if (!_frames.Contains(frame)) _frames.Add(frame);
            EnsureSharedHandle(frame.Dispatcher);
            SyncGlobalAvailability();
        }

        internal static void UnregisterFrame(ZoneFrameWindow frame)
        {
            if (frame == null) return;
            _frames.Remove(frame);
            if (_sharedInstance != null && ReferenceEquals(_sharedInstance._frame, frame))
            {
                _sharedInstance.DetachFrame();
            }
            if (_frames.Count == 0)
            {
                if (_hoverProbeTimer != null)
                {
                    _hoverProbeTimer.Stop();
                    _hoverProbeTimer = null;
                }
                if (_sharedInstance != null)
                {
                    var inst = _sharedInstance;
                    _sharedInstance = null;
                    try { inst.Close(); } catch (Exception diagEx) { DiagLog.Swallow("ZoneDragHandleWindow.UnregisterFrame", diagEx); }
                }
            }
        }

        internal static void SetGlobalSuspended(bool suspended)
        {
            _globalSuspended = suspended;
            if (suspended)
            {
                if (_hoverProbeTimer != null) _hoverProbeTimer.Stop();
                if (_sharedInstance != null && !_sharedInstance.IsInteracting && !_sharedInstance._mouseDown)
                {
                    _sharedInstance.HideHandle();
                }
            }
            else
            {
                SyncGlobalAvailability();
            }
        }

        internal static void SyncGlobalAvailability()
        {
            if (_frames.Count == 0 || _globalSuspended) return;
            bool anyVisible = false;
            for (int i = 0; i < _frames.Count; i++)
            {
                if (!_frames[i].IsQuickHidden && _frames[i].IsFrameVisibleForOverlay)
                {
                    anyVisible = true;
                    break;
                }
            }
            if (_hoverProbeTimer != null)
            {
                if (anyVisible && !_hoverProbeTimer.IsEnabled) _hoverProbeTimer.Start();
                else if (!anyVisible && _hoverProbeTimer.IsEnabled && (_sharedInstance == null || !_sharedInstance.IsInteracting))
                    _hoverProbeTimer.Stop();
            }
        }

        internal static void OnFrameHidden(ZoneFrameWindow frame)
        {
            if (_sharedInstance != null && ReferenceEquals(_sharedInstance._frame, frame) && !_sharedInstance.IsInteracting)
            {
                _sharedInstance.HideHandle();
            }
            SyncGlobalAvailability();
        }

        internal static void EnsureBoundHandleZOrder(ZoneFrameWindow frame)
        {
            if (_sharedInstance == null || !ReferenceEquals(_sharedInstance._frame, frame) || !_sharedInstance.IsVisible) return;
            IntPtr dh = new System.Windows.Interop.WindowInteropHelper(_sharedInstance).Handle;
            if (dh != IntPtr.Zero) Win32Desktop.EnsureWindowAboveDesktop(dh);
        }

        internal static void CollectSharedHandleIfVisible(List<IntPtr> target)
        {
            if (target == null || _sharedInstance == null || !_sharedInstance.IsVisible) return;
            IntPtr dh = new System.Windows.Interop.WindowInteropHelper(_sharedInstance).Handle;
            if (dh != IntPtr.Zero && !target.Contains(dh)) target.Add(dh);
        }

        internal static bool IsFrameInteracting(ZoneFrameWindow frame)
        {
            return _sharedInstance != null && ReferenceEquals(_sharedInstance._frame, frame) && _sharedInstance.IsInteracting;
        }

        internal static void SyncIfBound(ZoneFrameWindow frame)
        {
            if (_sharedInstance == null || !ReferenceEquals(_sharedInstance._frame, frame)) return;
            _sharedInstance.SyncGeometryFromFrame(frame);
        }

        internal static bool AttachToFrameForTest(ZoneFrameWindow frame)
        {
            if (frame == null) return false;
            EnsureSharedHandle(frame.Dispatcher);
            if (_sharedInstance == null) return false;
            _sharedInstance.BindToFrame(frame, false);
            return ReferenceEquals(_sharedInstance._frame, frame);
        }

        private static void EnsureSharedHandle(Dispatcher disp)
        {
            if (_sharedInstance == null)
            {
                _sharedInstance = new ZoneDragHandleWindow();
            }
            if (_hoverProbeTimer == null && disp != null)
            {
                _hoverProbeTimer = new DispatcherTimer(DispatcherPriority.Background, disp)
                {
                    Interval = TimeSpan.FromMilliseconds(75)
                };
                _hoverProbeTimer.Tick += OnHoverProbeTick;
            }
        }

        private static void OnHoverProbeTick(object sender, EventArgs e)
        {
            if (_sharedInstance == null || _frames.Count == 0 || _globalSuspended)
            {
                if (_hoverProbeTimer != null) _hoverProbeTimer.Stop();
                return;
            }
            if (_sharedInstance.IsInteracting || _sharedInstance._mouseDown) return;

            if (SharedWallpaperTextureHub.IsExternalForegroundAppActive())
            {
                _sharedInstance.HideHandle();
                return;
            }

            POINT pt;
            if (!GetCursorPos(out pt)) return;
            if (pt.X == _lastProbeCursor.X && pt.Y == _lastProbeCursor.Y) return;
            _lastProbeCursor = pt;

            ZoneFrameWindow hitFrame = null;
            for (int i = 0; i < _frames.Count; i++)
            {
                var f = _frames[i];
                if (f.IsQuickHidden || !f.IsFrameVisibleForOverlay) continue;
                if (pt.X >= f.HeaderPxLeft && pt.X < f.HeaderPxRight && pt.Y >= f.HeaderPxTop && pt.Y < f.HeaderPxBottom)
                {
                    hitFrame = f;
                    break;
                }
            }

            if (hitFrame != null)
            {
                _sharedInstance.BindToFrame(hitFrame, true);
            }
            else
            {
                _sharedInstance.HideHandle();
            }
        }

        private void SyncInteractingCount()
        {
            bool active = _dragging || _snapping;
            if (active != _countedAsInteracting)
            {
                _countedAsInteracting = active;
                Interlocked.Add(ref _interactingCount, active ? 1 : -1);
            }
        }

        // Smooth landing snap animation state
        private long _snapStartTicks;
        private double _snapFromFrameX, _snapFromFrameY, _snapToFrameX, _snapToFrameY;
        private double _snapFromHandleX, _snapFromHandleY, _snapToHandleX, _snapToHandleY;
        private Window _snapGhost;
        private IntPtr _ghostHwnd;

        private ZoneDragHandleWindow()
        {
            WindowStyle = WindowStyle.None;
            AllowsTransparency = true;
            Background = Brushes.Transparent;
            ShowInTaskbar = false;
            ResizeMode = ResizeMode.NoResize;
            Topmost = false;
            ShowActivated = false;
            Width = 120;
            Height = 24;
            Left = -32000;
            Top = -32000;

            _pill = new Border
            {
                CornerRadius = new CornerRadius(7),
                Background = _pillRestBg,
                BorderBrush = Brushes.Transparent,
                BorderThickness = new Thickness(1),
                Cursor = Cursors.SizeAll,
                ToolTip = "按住拖动此标题栏，即可丝滑移动整个分区与图标"
            };
            Content = _pill;

            _pill.MouseEnter += delegate
            {
                if (!_dragging)
                {
                    _pill.Background = _pillHoverBg;
                    _pill.BorderBrush = _pillHoverBorder;
                }
            };
            _pill.MouseLeave += delegate
            {
                if (!_dragging)
                {
                    _pill.Background = _pillRestBg;
                    _pill.BorderBrush = Brushes.Transparent;
                }
            };

            _pill.MouseLeftButtonDown += OnHandleMouseDown;
            _pill.MouseMove += OnHandleMouseMove;
            _pill.MouseLeftButtonUp += OnHandleMouseUp;
            _pill.LostMouseCapture += delegate { FinishDrag(); };
            Closed += delegate
            {
                _mouseDown = false;
                _dragging = false;
                _snapping = false;
                SyncInteractingCount();
                UnhookRendering();
                CloseSnapGhost();
            };

            Win32Desktop.PinDraggableHeaderToDesktop(this);
        }

        public bool IsInteracting { get { return _dragging || _snapping; } }

        private void BindToFrame(ZoneFrameWindow frame, bool showAndRaise)
        {
            if (frame == null || _dragging || _snapping) return;
            bool changedFrame = !ReferenceEquals(_frame, frame);
            _frame = frame;
            _zone = frame.ZoneConfig;
            _metrics = frame.ZoneMetrics;
            _onDragCommitted = frame.DragCommittedCallback;
            _frameHwnd = IntPtr.Zero;

            Left = frame.HeaderDipLeft;
            Top = frame.HeaderDipTop;
            Width = frame.HeaderDipW;
            Height = frame.HeaderDipH;

            if (showAndRaise)
            {
                bool wasVisible = IsVisible;
                if (!wasVisible) Show();
                if (!wasVisible || changedFrame)
                {
                    IntPtr dh = new System.Windows.Interop.WindowInteropHelper(this).Handle;
                    if (dh != IntPtr.Zero) Win32Desktop.EnsureWindowAboveDesktop(dh);
                }
            }
        }

        private void SyncGeometryFromFrame(ZoneFrameWindow frame)
        {
            if (_dragging || _snapping || frame == null) return;
            _zone = frame.ZoneConfig;
            _metrics = frame.ZoneMetrics;
            _onDragCommitted = frame.DragCommittedCallback;
            Left = frame.HeaderDipLeft;
            Top = frame.HeaderDipTop;
            Width = frame.HeaderDipW;
            Height = frame.HeaderDipH;
        }

        private void DetachFrame()
        {
            if (_dragging || _snapping)
            {
                _mouseDown = false;
                _dragging = false;
                _snapping = false;
                SyncInteractingCount();
                UnhookRendering();
                CloseSnapGhost();
            }
            _frame = null;
            _zone = null;
            _onDragCommitted = null;
            _frameHwnd = IntPtr.Zero;
            HideHandle();
        }

        private void HideHandle()
        {
            if (_dragging || _snapping || _mouseDown) return;
            _pill.Background = _pillRestBg;
            _pill.BorderBrush = Brushes.Transparent;
            if (IsVisible && Visibility != Visibility.Hidden)
            {
                Visibility = Visibility.Hidden;
            }
        }

        private void HookRendering()
        {
            if (_renderingHooked) return;
            _renderingHooked = true;
            CompositionTarget.Rendering += OnVSyncFrame;
        }

        private void UnhookRendering()
        {
            if (!_renderingHooked) return;
            _renderingHooked = false;
            CompositionTarget.Rendering -= OnVSyncFrame;
        }

        private void EnsureSnapGhost()
        {
            if (_snapGhost != null || _frame == null) return;
            var accent = _zone != null ? UiTheme.ParseHex(_zone.Accent, 220) : Color.FromArgb(220, 56, 189, 248);
            var fill = _zone != null ? UiTheme.ParseHex(_zone.Accent, 32) : Color.FromArgb(32, 56, 189, 248);
            _snapGhost = new Window
            {
                WindowStyle = WindowStyle.None,
                AllowsTransparency = true,
                Background = Brushes.Transparent,
                ShowInTaskbar = false,
                ResizeMode = ResizeMode.NoResize,
                Topmost = false,
                ShowActivated = false,
                IsHitTestVisible = false,
                Width = _frame.Width,
                Height = _frame.Height,
                Left = _frame.Left,
                Top = _frame.Top,
                Content = new Border
                {
                    CornerRadius = new CornerRadius(12),
                    Background = new SolidColorBrush(fill),
                    BorderBrush = new SolidColorBrush(accent),
                    BorderThickness = new Thickness(1.6)
                }
            };
            Win32Desktop.PinClickThroughFrameToDesktop(_snapGhost);
            _snapGhost.Show();
            _ghostHwnd = new System.Windows.Interop.WindowInteropHelper(_snapGhost).Handle;
        }

        private void CloseSnapGhost()
        {
            if (_snapGhost != null)
            {
                try { _snapGhost.Close(); } catch (Exception diagEx) { DiagLog.Swallow("ZoneFrameWindow.CloseSnapGhost", diagEx); }
                _snapGhost = null;
                _ghostHwnd = IntPtr.Zero;
            }
        }

        private void MoveWindowsAtomicPx(double frameX, double frameY, double handleX, double handleY, bool moveGhost, double ghostX, double ghostY)
        {
            if (_frame == null) return;
            if (_frameHwnd == IntPtr.Zero)
                _frameHwnd = _frame.GetFrameHwnd();
            if (_handleHwnd == IntPtr.Zero)
                _handleHwnd = new System.Windows.Interop.WindowInteropHelper(this).Handle;

            if (_frameHwnd != IntPtr.Zero && _handleHwnd != IntPtr.Zero)
            {
                int count = (moveGhost && _ghostHwnd != IntPtr.Zero) ? 3 : 2;
                IntPtr hdwp = BeginDeferWindowPos(count);
                if (hdwp != IntPtr.Zero)
                {
                    hdwp = DeferWindowPos(hdwp, _frameHwnd, IntPtr.Zero, (int)Math.Round(frameX), (int)Math.Round(frameY), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    if (hdwp != IntPtr.Zero)
                        hdwp = DeferWindowPos(hdwp, _handleHwnd, IntPtr.Zero, (int)Math.Round(handleX), (int)Math.Round(handleY), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    if (hdwp != IntPtr.Zero && moveGhost && _ghostHwnd != IntPtr.Zero)
                        hdwp = DeferWindowPos(hdwp, _ghostHwnd, IntPtr.Zero, (int)Math.Round(ghostX), (int)Math.Round(ghostY), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    if (hdwp != IntPtr.Zero)
                        EndDeferWindowPos(hdwp);
                    return;
                }
            }

            double sx = Math.Max(0.5, _metrics.DpiScaleX);
            double sy = Math.Max(0.5, _metrics.DpiScaleY);
            _frame.Left = frameX / sx;
            _frame.Top = frameY / sy;
            Left = handleX / sx;
            Top = handleY / sy;
        }

        private void OnHandleMouseDown(object sender, MouseButtonEventArgs e)
        {
            if (_zone == null || _frame == null) return;
            SharedWallpaperTextureHub.EnsureStaticPipelineWarmForInteraction();
            double sx = Math.Max(0.5, _metrics.DpiScaleX);
            double sy = Math.Max(0.5, _metrics.DpiScaleY);
            if (_snapping)
            {
                _snapping = false;
                SyncInteractingCount();
                UnhookRendering();
                MoveWindowsAtomicPx(_snapToFrameX, _snapToFrameY, _snapToHandleX, _snapToHandleY, false, 0, 0);
                _frame.Left = _snapToFrameX / sx;
                _frame.Top = _snapToFrameY / sy;
                Left = _snapToHandleX / sx;
                Top = _snapToHandleY / sy;
            }
            _mouseDown = true;
            _dragging = false;
            GetCursorPos(out _startCursor);
            _latestCursor = _startCursor;
            _lastAppliedDx = 0;
            _lastAppliedDy = 0;
            _startCol = _zone.StartCol;
            _startRow = _zone.StartRow;
            _previewCol = _startCol;
            _previewRow = _startRow;

            _startFrameLeftPx = _frame.Left * sx;
            _startFrameTopPx = _frame.Top * sy;
            _startHandleLeftPx = Left * sx;
            _startHandleTopPx = Top * sy;
            _curFrameLeftPx = _startFrameLeftPx;
            _curFrameTopPx = _startFrameTopPx;
            _curHandleLeftPx = _startHandleLeftPx;
            _curHandleTopPx = _startHandleTopPx;
            _frameHwnd = _frame.GetFrameHwnd();
            _handleHwnd = new System.Windows.Interop.WindowInteropHelper(this).Handle;

            _pill.CaptureMouse();
            e.Handled = true;
        }

        private void OnHandleMouseMove(object sender, MouseEventArgs e)
        {
            if (!_mouseDown || _zone == null || _frame == null) return;
            GetCursorPos(out _latestCursor);
            if (!_dragging)
            {
                int dx = _latestCursor.X - _startCursor.X;
                int dy = _latestCursor.Y - _startCursor.Y;
                if (Math.Abs(dx) < 5 && Math.Abs(dy) < 5) return;
                _dragging = true;
                SyncInteractingCount();
                SharedWallpaperTextureHub.NotifyInteractionBurst();
                _pill.Background = _pillDragBg;
                _pill.BorderBrush = _pillDragBorder;
                EnsureSnapGhost();
                HookRendering();
            }
        }

        private void OnVSyncFrame(object sender, EventArgs e)
        {
            if (_frame == null)
            {
                _dragging = false;
                _snapping = false;
                SyncInteractingCount();
                UnhookRendering();
                return;
            }

            if (_dragging && _zone != null)
            {
                int dxPx = _latestCursor.X - _startCursor.X;
                int dyPx = _latestCursor.Y - _startCursor.Y;
                if (dxPx == _lastAppliedDx && dyPx == _lastAppliedDy) return;
                _lastAppliedDx = dxPx;
                _lastAppliedDy = dyPx;

                _curFrameLeftPx = _startFrameLeftPx + dxPx;
                _curFrameTopPx = _startFrameTopPx + dyPx;
                _curHandleLeftPx = _startHandleLeftPx + dxPx;
                _curHandleTopPx = _startHandleTopPx + dyPx;

                int maxCol = Math.Max(0, _metrics.TotalCols - Math.Max(1, _zone.Cols));
                int maxRow = Math.Max(0, _metrics.TotalRows - Math.Max(1, _zone.Rows));
                int newCol = Math.Max(0, Math.Min(maxCol, _startCol + (int)Math.Round((double)dxPx / Math.Max(32, _metrics.CellW))));
                int newRow = Math.Max(0, Math.Min(maxRow, _startRow + (int)Math.Round((double)dyPx / Math.Max(32, _metrics.CellH))));

                bool cellChanged = (newCol != _previewCol || newRow != _previewRow);
                _previewCol = newCol;
                _previewRow = newRow;

                double ghostX = _startFrameLeftPx;
                double ghostY = _startFrameTopPx;
                if (cellChanged)
                {
                    var previewZone = new DesktopZoneConfig
                    {
                        Id = _zone.Id,
                        StartCol = _previewCol,
                        StartRow = _previewRow,
                        Cols = _zone.Cols,
                        Rows = _zone.Rows
                    };
                    var previewRect = DesktopEngine.ComputeSingleZonePixelRect(previewZone, _metrics);
                    ghostX = previewRect.FrameLeft;
                    ghostY = previewRect.FrameTop;
                    if (_snapGhost != null)
                    {
                        double sx = Math.Max(0.5, _metrics.DpiScaleX);
                        double sy = Math.Max(0.5, _metrics.DpiScaleY);
                        _snapGhost.Width = Math.Max(80, previewRect.FrameWidth / sx);
                        _snapGhost.Height = Math.Max(80, previewRect.FrameHeight / sy);
                    }
                }
                MoveWindowsAtomicPx(_curFrameLeftPx, _curFrameTopPx, _curHandleLeftPx, _curHandleTopPx, cellChanged, ghostX, ghostY);
                _frame.UpdateGpuRectForScreenPx(_curFrameLeftPx, _curFrameTopPx);
                return;
            }

            if (_snapping)
            {
                double elapsedMs = (System.Diagnostics.Stopwatch.GetTimestamp() - _snapStartTicks) * 1000.0 / System.Diagnostics.Stopwatch.Frequency;
                double t = Math.Min(1.0, Math.Max(0.0, elapsedMs / 145.0));
                double inv = 1.0 - t;
                double ease = 1.0 - inv * inv * inv;

                double fx = _snapFromFrameX + (_snapToFrameX - _snapFromFrameX) * ease;
                double fy = _snapFromFrameY + (_snapToFrameY - _snapFromFrameY) * ease;
                double hx = _snapFromHandleX + (_snapToHandleX - _snapFromHandleX) * ease;
                double hy = _snapFromHandleY + (_snapToHandleY - _snapFromHandleY) * ease;
                MoveWindowsAtomicPx(fx, fy, hx, hy, false, 0, 0);
                _frame.UpdateGpuRectForScreenPx(fx, fy);

                if (t >= 1.0)
                {
                    _snapping = false;
                    SyncInteractingCount();
                    UnhookRendering();
                    double sx = Math.Max(0.5, _metrics.DpiScaleX);
                    double sy = Math.Max(0.5, _metrics.DpiScaleY);
                    _frame.Left = _snapToFrameX / sx;
                    _frame.Top = _snapToFrameY / sy;
                    Left = _snapToHandleX / sx;
                    Top = _snapToHandleY / sy;
                    if (_zone != null && _onDragCommitted != null)
                        _onDragCommitted(_zone.Id);
                }
            }
        }

        private void OnHandleMouseUp(object sender, MouseButtonEventArgs e)
        {
            if (_pill.IsMouseCaptured) _pill.ReleaseMouseCapture();
            FinishDrag();
            e.Handled = true;
        }

        private void FinishDrag()
        {
            if (!_mouseDown) return;
            bool wasDragging = _dragging;
            _mouseDown = false;
            _dragging = false;
            SyncInteractingCount();
            _pill.Background = _pillRestBg;
            _pill.BorderBrush = Brushes.Transparent;
            CloseSnapGhost();

            if (!wasDragging || _zone == null || _frame == null)
            {
                UnhookRendering();
                return;
            }

            int deltaCol = _previewCol - _startCol;
            int deltaRow = _previewRow - _startRow;
            if (deltaCol != 0 || deltaRow != 0)
            {
                _zone.StartCol = _previewCol;
                _zone.StartRow = _previewRow;
                _zone.CustomPosition = true;
            }

            var targetRect = DesktopEngine.ComputeSingleZonePixelRect(_zone, _metrics);

            _snapFromFrameX = _curFrameLeftPx;
            _snapFromFrameY = _curFrameTopPx;
            _snapFromHandleX = _curHandleLeftPx;
            _snapFromHandleY = _curHandleTopPx;
            _snapToFrameX = targetRect.FrameLeft;
            _snapToFrameY = targetRect.FrameTop;
            _snapToHandleX = targetRect.FrameLeft;
            _snapToHandleY = targetRect.HeaderAtBottom
                ? (targetRect.FrameTop + targetRect.FrameHeight - targetRect.HeaderHeight)
                : targetRect.FrameTop;
            _snapStartTicks = System.Diagnostics.Stopwatch.GetTimestamp();
            _snapping = true;
            SyncInteractingCount();
            HookRendering();
        }
    }
}
