using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;
using System.Windows.Threading;

namespace DeskPilot
{
    /// <summary>
    /// Modern, sleek, ON-DEMAND native WPF workbench (normal window, NEVER Topmost, zero desktop overlay bloat).
    /// Closing hides to the system tray. Heavy page resources are released after a grace period.
    /// </summary>
    public partial class MainWindow : Window
    {
        private readonly DesktopEngine _engine;
        private readonly AutoWatcherDaemon _daemon;
        private readonly TaskbarBeautifier _taskbarBeautifier;
        private readonly NativeWallpaperEngine _nativeWallpaper;
        private readonly Action _onExitApp;
        private readonly Action _onRefreshTray;
        private readonly Action _onSyncZoneFrames;
        private readonly Action _onSyncBeauty;
        private readonly Action _onStartScreenshotTranslate;
        private readonly Action _onSyncTranslateHotkey;
        private readonly Action _onHibernatedIdle;
        private readonly Action<NativeWallpaperRuntimeStats> _nativeStatusHandler;
        private bool _isClosed;

        internal Action<string> OnConsoleTaskbarAction;
        internal Action<string> OnConsoleDaemonAction;
        internal Func<string> OnConsoleQueryDaemonSummary;
        internal Action<string> OnConsoleNativeWallpaperAction;
        internal Func<NativeWallpaperRuntimeStats> OnConsoleQueryNativeWallpaperStats;

        private void NotifyTaskbarAction(string action)
        {
            if (_taskbarBeautifier != null)
            {
                if (action == "restore") _taskbarBeautifier.RestoreNativeTaskbar();
                else if (action == "sync") _taskbarBeautifier.SyncWithConfigAsync();
                else _taskbarBeautifier.NotifyConfigChanged();
            }
            else if (OnConsoleTaskbarAction != null)
            {
                OnConsoleTaskbarAction(action);
            }
        }

        private void NotifyDaemonAction(string action)
        {
            if (_daemon != null)
            {
                if (action == "cooldown") _daemon.ApplyLiveCooldown();
                else if (action == "trigger") _daemon.TriggerCheckNow();
                else _daemon.StartOrRestart();
            }
            else if (OnConsoleDaemonAction != null)
            {
                OnConsoleDaemonAction(action);
            }
        }

        private string GetDaemonSummaryForUi()
        {
            if (_daemon != null) return _daemon.LastActivitySummary;
            if (OnConsoleQueryDaemonSummary != null) return OnConsoleQueryDaemonSummary() ?? "未启动";
            return "未启动";
        }

        private void NotifyNativeWallpaperAction(string action)
        {
            if (_nativeWallpaper != null)
            {
                if (action == "pause") _nativeWallpaper.SetManualPaused(true);
                else if (action == "resume") _nativeWallpaper.SetManualPaused(false);
                else if (action == "apply") _nativeWallpaper.ApplyConfigLive(_engine.Config.NativeWallpaper);
                else if (action == "stop_for_we") _nativeWallpaper.Stop(false);
            }
            else if (OnConsoleNativeWallpaperAction != null)
            {
                OnConsoleNativeWallpaperAction(action);
            }
        }

        private NativeWallpaperRuntimeStats GetNativeWallpaperStatsForUi()
        {
            if (_nativeWallpaper != null) return _nativeWallpaper.GetStats();
            if (OnConsoleQueryNativeWallpaperStats != null) return OnConsoleQueryNativeWallpaperStats() ?? new NativeWallpaperRuntimeStats();
            return new NativeWallpaperRuntimeStats();
        }

        private int _activeTab = 0; // 0: Zones Map, 1: Cleanup Radar, 2: Loose Files & Undo, 3: Storage Map, 4: Taskbar & Dock Beauty, 5: Software Uninstaller & Maintenance, 6: Auto Watch & AI, 7: Wallpapers, 8: AI Translate
        private int _lastRenderedTab = -1;
        private string _selectedZoneId;
        private string _cleanupFilter = "all";
        private readonly HashSet<string> _selectedCleanupPaths = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        private List<LooseFilePlanItem> _loosePlan = new List<LooseFilePlanItem>();
        private string _searchQuery = "";

        // HiBit-style Software Uninstaller, Big-Ticket Junk Cleaner & Software Mover state
        private int _maintSubTab = 0; // 0: Installed Apps, 1: Startup Manager, 2: System Junk Cleaner, 3: Software Move
        private List<InstalledAppInfo> _installedApps = new List<InstalledAppInfo>();
        private bool _appsLoaded;
        private bool _appsLoading;
        private bool _includeUwpApps;
        private string _appSortMode = "name"; // "name" | "size" | "date"
        private string _appFilterMode = "all"; // "all" | "large"
        private InstalledAppInfo _leftoverTargetApp;
        private bool _leftoverAppStillPresent;
        private List<LeftoverItem> _leftovers = new List<LeftoverItem>();
        private List<StartupEntryInfo> _startupEntries = new List<StartupEntryInfo>();
        private List<JunkCategoryInfo> _junkCategories = new List<JunkCategoryInfo>();
        private bool _junkLoading;
        private bool _junkCleaning;
        private List<MovableAppInfo> _movableApps = new List<MovableAppInfo>();
        private List<SoftwareMoveRecord> _movedRecords = new List<SoftwareMoveRecord>();
        private List<MoveDriveInfo> _moveDrives = new List<MoveDriveInfo>();
        private string _selectedMoveDrive = "";
        private bool _moveLoaded;
        private bool _moveLoading;
        private bool _moveBusy;
        private bool _maintBusy;
        private bool _recycleBusy;
        private bool _showAllInstalledApps;
        private bool _weLoaded;
        private bool _weLoading;
        private bool _weBusy;
        private WeInstallStatus _weStatus;
        private List<WeWallpaperItem> _weItems = new List<WeWallpaperItem>();
        private string _weTypeFilter = "all"; // "all" | "scene" | "video" | "web"
        private string _wpCenterMode = "native"; // "native" | "we"
        private TextBlock _nativeWpLiveBadgeText;
        private Border _nativeWpLiveBadge;
        private TextBlock _nativeWpGpuInfoText;
        private System.Windows.Threading.DispatcherTimer _searchDebounceTimer;

        private TextBlock _headerStatsText;
        private TextBlock _brandTitleText;
        private TextBlock _brandSubText;
        private TextBlock _statusBarText;
        private TextBlock _watchStatusText;
        private StackPanel _navStack;
        private Border _pillNavBar;
        private DockPanel _subNavBar;
        private StackPanel _subNavHost;
        private StackPanel _subNavRight;
        private Grid _windowRootGrid;
        private Border _shellShadowLayer;
        private Border _shellOuter;
        private Border _shellSheen;
        private Grid _shellClipHost;
        private Border _topBar;
        private Border _contentHost;
        private Border _statusBorder;
        private Border _searchWrap;
        private TextBox _searchBox;
        private Border _searchClearBtn;
        private bool _suppressSearchTextChanged;
        private Button _glassModeBtn;
        private Button _winRefreshBtn;
        private Button _winExitBtn;
        private Button _winMinBtn;
        private Button _winMaxBtn;
        private Button _winHideBtn;
        private string _beautySubPage = "catalog"; // "catalog" | "widgets"
        private string _settingsSection = "taskbar"; // "taskbar" | "dock" | "topbar" | "island" | "zones" | "quickhide" | "radial" | "widgets" | "theme" | "autowatch"
        private BitmapSource _wallpaperThumb;
        private Image _mapPreview;
        private TextBlock _mapHint;
        private int thumbnailVersion;

        private string GlassMode
        {
            get { return string.IsNullOrEmpty(_engine.Config.PanelGlassMode) ? "lume_dark" : _engine.Config.PanelGlassMode; }
        }

        public MainWindow(DesktopEngine engine, AutoWatcherDaemon daemon, TaskbarBeautifier taskbarBeautifier, NativeWallpaperEngine nativeWallpaper, Action onExitApp, Action onRefreshTray, Action onSyncZoneFrames, Action onSyncBeauty, Action onStartScreenshotTranslate = null, Action onSyncTranslateHotkey = null, Action onHibernatedIdle = null)
        {
            _engine = engine;
            _daemon = daemon;
            _taskbarBeautifier = taskbarBeautifier;
            _nativeWallpaper = nativeWallpaper;
            _onExitApp = onExitApp;
            _onRefreshTray = onRefreshTray;
            _onSyncZoneFrames = onSyncZoneFrames;
            _onSyncBeauty = onSyncBeauty;
            _onStartScreenshotTranslate = onStartScreenshotTranslate;
            _onSyncTranslateHotkey = onSyncTranslateHotkey;
            _onHibernatedIdle = onHibernatedIdle;

            if (_nativeWallpaper != null)
            {
                _nativeStatusHandler = delegate(NativeWallpaperRuntimeStats st)
                {
                    if (_isClosed) return;
                    Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (!_isClosed) UpdateNativeWallpaperStatusLive(st);
                    }));
                };
                _nativeWallpaper.StatusChanged += _nativeStatusHandler;
            }

            Title = "DeskPilot · 原生桌面空间分区与清理管家";
            try
            {
                var appIcon = IconService.GetDeskPilotBrandIcon(64);
                if (appIcon != null) Icon = appIcon;
            }
            catch (Exception diagEx) { DiagLog.Swallow("MainWindow.General", diagEx); }
            Width = 1232;
            Height = 796;
            MinWidth = 980;
            MinHeight = 640;
            WindowStartupLocation = WindowStartupLocation.CenterScreen;
            WindowStyle = WindowStyle.None;
            AllowsTransparency = true;
            Background = Brushes.Transparent;
            Foreground = UiTheme.FgPrimary(GlassMode);
            Topmost = false; // NEVER Topmost! Normal desktop window!

            UiTheme.ApplyGlassControlStyles(this, GlassMode);
            FontFamily = new FontFamily("Microsoft YaHei UI");
            UseLayoutRounding = true;
            SnapsToDevicePixels = true;
            TextOptions.SetTextFormattingMode(this, TextFormattingMode.Display);
            TextOptions.SetTextRenderingMode(this, TextRenderingMode.ClearType);
            TextOptions.SetTextHintingMode(this, TextHintingMode.Fixed);
            RenderOptions.SetClearTypeHint(this, ClearTypeHint.Enabled);
            RenderOptions.SetBitmapScalingMode(this, BitmapScalingMode.HighQuality);

            if (_engine.Config.Zones.Count > 0)
                _selectedZoneId = _engine.Config.Zones[0].Id;

            BuildShell();
            SourceInitialized += delegate
            {
                try
                {
                    if (_isClosed) return;
                    var src = PresentationSource.FromVisual(this) as HwndSource;
                    if (src != null && !ReferenceEquals(_hwndSource, src))
                    {
                        if (_hwndSource != null)
                        {
                            try { _hwndSource.RemoveHook(WndProcHook); } catch (Exception detachEx) { DiagLog.Swallow("MainWindow.RemoveOldWndProcHook", detachEx); }
                        }
                        _hwndSource = src;
                        _hwndSource.AddHook(WndProcHook);
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("MainWindow.SourceInitialized", diagEx); }
            };
            StateChanged += delegate
            {
                UpdateShellCornerChrome();
                if (_isClosed) return;
                if (WindowState == WindowState.Minimized)
                {
                    if (!_minimizeRecycleTimer.IsEnabled)
                        _minimizeRecycleTimer.Start();
                }
                else
                {
                    CancelPendingIdleRelease();
                    bool prevRestoring = _restoringVisibility;
                    _restoringVisibility = true;
                    try
                    {
                        if (Visibility != Visibility.Visible)
                            Visibility = Visibility.Visible;
                        if (Opacity < 0.99)
                            Opacity = 1.0;
                        EnsureVisibleOnScreen();
                        RestoreContentIfReleased();
                        InvalidateVisual();
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("MainWindow.StateChanged.Restore", diagEx); }
                    finally
                    {
                        _restoringVisibility = prevRestoring;
                    }
                }
            };
            IsVisibleChanged += delegate
            {
                _releaseTimer.Stop();
                _releaseTimer.Interval = FastIdleReleaseDelay;
                if (!IsVisible)
                {
                    _minimizeRecycleTimer.Stop();
                    if (_searchDebounceTimer != null) _searchDebounceTimer.Stop();
                    if (_weSearchDebounceTimer != null) _weSearchDebounceTimer.Stop();
                    CancelMaintenanceScan();
                    CancelTextTranslation();
                    StopWatchingLibrary();
                    if (_isClosed) return;
                    if (CanRecycleIdleResources())
                    {
                        ReleaseHeavyContentImmediately();
                        _releaseTimer.Interval = FastIdleReleaseDelay;
                    }
                    else
                    {
                        _releaseTimer.Interval = BusyIdlePollInterval;
                    }
                    _releaseTimer.Start();
                }
                else if (WindowState == WindowState.Minimized)
                {
                    if (!_minimizeRecycleTimer.IsEnabled)
                        _minimizeRecycleTimer.Start();
                }
                else
                {
                    _minimizeRecycleTimer.Stop();
                    if (!_isClosed && !_restoringVisibility)
                    {
                        RestoreContentIfReleased();
                    }
                }
            };
            _releaseTimer.Tick += delegate
            {
                if (_isClosed || IsVisible)
                {
                    _releaseTimer.Stop();
                    _releaseTimer.Interval = FastIdleReleaseDelay;
                    return;
                }
                if (!CanRecycleIdleResources())
                {
                    if (_releaseTimer.Interval != BusyIdlePollInterval)
                        _releaseTimer.Interval = BusyIdlePollInterval;
                    return;
                }
                _releaseTimer.Stop();
                _releaseTimer.Interval = FastIdleReleaseDelay;
                ReleaseHeavyContentAndTriggerRecycle();
            };
            _minimizeRecycleTimer.Tick += delegate
            {
                if (_isClosed || !IsVisible || WindowState != WindowState.Minimized) { _minimizeRecycleTimer.Stop(); return; }
                if (!CanRecycleIdleResources()) return;
                _minimizeRecycleTimer.Stop();
                Hide();
                _releaseTimer.Stop();
                ReleaseHeavyContentAndTriggerRecycle();
            };
            Closed += delegate
            {
                _isClosed = true;
                _releaseTimer.Stop();
                _minimizeRecycleTimer.Stop();
                if (_hwndSource != null)
                {
                    try { _hwndSource.RemoveHook(WndProcHook); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.Closed.RemoveHook", diagEx); }
                    _hwndSource = null;
                }
                if (_searchDebounceTimer != null) _searchDebounceTimer.Stop();
                if (_weSearchDebounceTimer != null) _weSearchDebounceTimer.Stop();
                if (_translateDebounceTimer != null) _translateDebounceTimer.Stop();
                if (_nativeWallpaper != null && _nativeStatusHandler != null)
                {
                    try { _nativeWallpaper.StatusChanged -= _nativeStatusHandler; } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.General", diagEx); }
                }
                CancelMaintenanceScan();
                CancelTextTranslation();
                StopWatchingLibrary();
                if (_contentHost != null) _contentHost.Child = null;
                Content = null;
                _wallpaperThumb = null;
                ++thumbnailVersion;
                ReleasePageReferences();
                ReleaseWorkshopIdleResources();
            };
            Loaded += async delegate
            {
                try
                {
                    if (!_openingFromTray)
                    {
                        RefreshWallpaperThumbnailAsync();
                        await RefreshDataAsync();
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("MainWindow.General", diagEx); }
            };
        }

        private void UpdateShellCornerChrome()
        {
            if (_windowRootGrid == null || _shellOuter == null || _shellShadowLayer == null) return;
            bool max = WindowState == WindowState.Maximized;
            _windowRootGrid.Margin = max ? new Thickness(0) : new Thickness(16);
            _shellOuter.CornerRadius = max ? new CornerRadius(0) : new CornerRadius(26);
            _shellShadowLayer.CornerRadius = max ? new CornerRadius(0) : new CornerRadius(26);
            _shellShadowLayer.Visibility = max ? Visibility.Collapsed : Visibility.Visible;
            UpdateShellClip();
        }

        private void UpdateShellClip()
        {
            if (_shellClipHost == null) return;
            double w = _shellClipHost.ActualWidth;
            double h = _shellClipHost.ActualHeight;
            if (w <= 0 || h <= 0) return;
            double rad = (WindowState == WindowState.Maximized) ? 0 : 25.0;
            _shellClipHost.Clip = new RectangleGeometry(new Rect(0, 0, w, h), rad, rad);
        }

        private const int WM_SHOWWINDOW = 0x0018;
        private static readonly TimeSpan FastIdleReleaseDelay = TimeSpan.FromMilliseconds(250);
        private static readonly TimeSpan BusyIdlePollInterval = TimeSpan.FromSeconds(2);
        private HwndSource _hwndSource;
        private bool _restoringVisibility;
        private bool _restoreDispatchPending;
        private bool _openingFromTray;
        private bool _heavyContentReleased;
        private readonly System.Windows.Threading.DispatcherTimer _releaseTimer =
            new System.Windows.Threading.DispatcherTimer { Interval = FastIdleReleaseDelay };
        private readonly System.Windows.Threading.DispatcherTimer _minimizeRecycleTimer =
            new System.Windows.Threading.DispatcherTimer { Interval = TimeSpan.FromSeconds(30) };

        private IntPtr WndProcHook(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
        {
            if (msg == WM_SHOWWINDOW && wParam != IntPtr.Zero && !_isClosed && !_restoringVisibility)
            {
                bool needsRestore = Visibility != Visibility.Visible
                    || _contentHost == null
                    || _contentHost.Child == null
                    || Opacity < 0.99;
                if (needsRestore && !_restoreDispatchPending)
                {
                    _restoreDispatchPending = true;
                    try
                    {
                        Dispatcher.BeginInvoke(DispatcherPriority.Send, new Action(delegate
                        {
                            _restoreDispatchPending = false;
                            EnsureRestoredAndVisible();
                        }));
                    }
                    catch (Exception diagEx)
                    {
                        _restoreDispatchPending = false;
                        DiagLog.Swallow("MainWindow.WndProcHook.DispatchRestore", diagEx);
                    }
                }
            }
            return IntPtr.Zero;
        }

        private void EnsureRestoredAndVisible()
        {
            if (_isClosed || _restoringVisibility) return;
            _restoringVisibility = true;
            try
            {
                CancelPendingIdleRelease();
                if (Visibility != Visibility.Visible)
                    Visibility = Visibility.Visible;
                if (WindowState == WindowState.Minimized)
                    WindowState = WindowState.Normal;
                Opacity = 1.0;
                Show();
                if (WindowState == WindowState.Minimized)
                    WindowState = WindowState.Normal;
                EnsureVisibleOnScreen();
                UpdateShellCornerChrome();
                RestoreContentIfReleased();
                InvalidateVisual();
                Activate();
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("MainWindow.EnsureRestoredAndVisible", diagEx);
            }
            finally
            {
                _restoringVisibility = false;
            }
        }

        private void RestoreContentIfReleased()
        {
            if (_isClosed || _contentHost == null || _contentHost.Child != null) return;
            _heavyContentReleased = false;
            RebuildNav();
            RenderActiveTab();
            if (_activeTab == 0 && _wallpaperThumb == null)
                RefreshWallpaperThumbnailAsync();
            if (_activeTab <= 4 && _engine.LatestSnapshot == null)
                RefreshDataAsync().SafeFireAndForget("MainWindow.RestoreContent.RefreshData");
            else if (_activeTab == 5)
                EnsureMaintenanceDataLoadedAsync().SafeFireAndForget("MainWindow.RestoreContent.Maint");
            else if (_activeTab == 7)
                EnsureWallpaperDataLoadedAsync().SafeFireAndForget("MainWindow.RestoreContent.Wallpaper");
        }

        private void ReleaseHeavyContentImmediately()
        {
            if (_heavyContentReleased && (_contentHost == null || _contentHost.Child == null) && _wallpaperThumb == null)
                return;

            if (_contentHost != null) _contentHost.Child = null;
            _wallpaperThumb = null;
            ++thumbnailVersion;
            ReleasePageReferences();
            ReleaseWorkshopIdleResources();
            if (!_appsLoading && _leftoverTargetApp == null)
            {
                _installedApps.Clear();
                _appsLoaded = false;
                _startupEntries.Clear();
            }
            if (!_junkLoading && !_junkCleaning)
            {
                _junkCategories.Clear();
            }
            if (!_moveLoading && !_moveBusy)
            {
                _movableApps.Clear();
                _movedRecords.Clear();
                _moveDrives.Clear();
                _moveLoaded = false;
            }
            ImageResources.TrimHidden();
            _heavyContentReleased = true;
        }

        private void ReleaseHeavyContentAndTriggerRecycle()
        {
            ReleaseHeavyContentImmediately();
            if (CanDisposeWhenHidden() && _onHibernatedIdle != null)
            {
                _onHibernatedIdle();
            }
        }

        internal bool CanRecycleIdleResources()
        {
            return !_isClosed
                && !_maintBusy
                && !_junkCleaning
                && !_moveBusy
                && !_moveLoading
                && !_weBusy
                && !_weLoading
                && !_nativeSwitching
                && (_wallpapers == null || !_wallpapers.Busy)
                && !_recycleBusy
                && !_appsLoading
                && !_translateBusy
                && _leftoverTargetApp == null
                && string.IsNullOrEmpty(_workshopDownloadingId)
                && _workshopDlQueue.Count == 0
                && !Program.HasActiveConsoleAuxiliaryWindows();
        }

        private void ReleasePageReferences()
        {
            _mapPreview = null;
            _mapHint = null;
            _currentWallpaper = null;
            _nativeWpGpuInfoText = null;
            _nativeWpLiveBadge = null;
            _nativeWpLiveBadgeText = null;
            _watchStatusText = null;
            ReleaseWallpaperManagementReferences();
            ReleaseTranslateReferences();
        }

        internal bool CanDisposeWhenHidden()
        {
            return !IsVisible && CanRecycleIdleResources();
        }

        internal void CancelPendingIdleRelease()
        {
            _releaseTimer.Stop();
            _releaseTimer.Interval = FastIdleReleaseDelay;
            _minimizeRecycleTimer.Stop();
        }

        internal void ScheduleConsoleIdleCheck()
        {
            if (_isClosed || IsVisible) return;
            _releaseTimer.Stop();
            if (CanRecycleIdleResources())
            {
                ReleaseHeavyContentImmediately();
                _releaseTimer.Interval = FastIdleReleaseDelay;
            }
            else
            {
                _releaseTimer.Interval = BusyIdlePollInterval;
            }
            _releaseTimer.Start();
        }

        internal static Rect ClampWindowBoundsToWorkArea(Rect current, Rect workArea, double minW, double minH)
        {
            double waW = workArea.Width > 100 ? workArea.Width : 1280;
            double waH = workArea.Height > 100 ? workArea.Height : 760;
            double w = (double.IsNaN(current.Width) || double.IsInfinity(current.Width) || current.Width < 100) ? 1232 : current.Width;
            double h = (double.IsNaN(current.Height) || double.IsInfinity(current.Height) || current.Height < 100) ? 796 : current.Height;
            if (w > waW) w = Math.Max(Math.Min(minW, waW), waW);
            if (h > waH) h = Math.Max(Math.Min(minH, waH), waH);

            double x = current.Left;
            double y = current.Top;
            bool badPos = double.IsNaN(x) || double.IsInfinity(x) || double.IsNaN(y) || double.IsInfinity(y)
                || x + w < workArea.Left + 80 || x > workArea.Right - 80
                || y + h < workArea.Top + 60 || y > workArea.Bottom - 60;
            if (badPos)
            {
                x = workArea.Left + Math.Max(0, (waW - w) / 2.0);
                y = workArea.Top + Math.Max(0, (waH - h) / 2.0);
            }
            else
            {
                if (x < workArea.Left - 24) x = workArea.Left;
                if (y < workArea.Top - 24) y = workArea.Top;
                if (x + w > workArea.Right + 24) x = Math.Max(workArea.Left, workArea.Right - w);
                if (y + h > workArea.Bottom + 24) y = Math.Max(workArea.Top, workArea.Bottom - h);
            }
            return new Rect(x, y, w, h);
        }

        private void EnsureVisibleOnScreen()
        {
            try
            {
                if (WindowState == WindowState.Maximized) return;
                Rect wa = SystemParameters.WorkArea;
                if (wa.Width < 100 || wa.Height < 100) return;
                Rect clamped = ClampWindowBoundsToWorkArea(new Rect(Left, Top, Width, Height), wa, MinWidth, MinHeight);
                if (Math.Abs(clamped.Width - Width) > 1.0) Width = clamped.Width;
                if (Math.Abs(clamped.Height - Height) > 1.0) Height = clamped.Height;
                if (double.IsNaN(Left) || Math.Abs(clamped.Left - Left) > 1.0) Left = clamped.Left;
                if (double.IsNaN(Top) || Math.Abs(clamped.Top - Top) > 1.0) Top = clamped.Top;
            }
            catch (Exception diagEx) { DiagLog.Swallow("MainWindow.EnsureVisibleOnScreen", diagEx); }
        }

        public void RestoreToCurrentTab()
        {
            OpenToTab(-1);
        }

        public void OpenToTab(int tabIndex)
        {
            OpenToTabInternalAsync(tabIndex).SafeFireAndForget("MainWindow.OpenToTab");
        }

        private async Task OpenToTabInternalAsync(int tabIndex)
        {
            try
            {
                if (_isClosed) return;
                bool keepCurrentTab = tabIndex < 0;
                int targetTab = keepCurrentTab
                    ? ((_activeTab >= 0 && _activeTab <= 10) ? _activeTab : 0)
                    : ((tabIndex <= 10) ? tabIndex : 0);

                Program.MarkConsoleOpenRequested(targetTab);
                CancelPendingIdleRelease();
                _heavyContentReleased = false;

                if (!keepCurrentTab)
                {
                    if (targetTab != 7) StopWatchingLibrary();
                    if (targetTab != 5) CancelMaintenanceScan();
                    _activeTab = targetTab;
                }
                else
                {
                    _activeTab = targetTab;
                }

                _openingFromTray = true;
                bool prevRestoring = _restoringVisibility;
                _restoringVisibility = true;
                try
                {
                    Visibility = Visibility.Visible;
                    if (WindowState == WindowState.Minimized) WindowState = WindowState.Normal;
                    EnsureVisibleOnScreen();
                    Opacity = 1.0;
                    Show();
                    if (WindowState == WindowState.Minimized) WindowState = WindowState.Normal;
                    EnsureVisibleOnScreen();
                    UpdateShellCornerChrome();
                }
                finally
                {
                    _restoringVisibility = prevRestoring;
                }

                bool contentWasEmpty = _contentHost != null && _contentHost.Child == null;
                if (!keepCurrentTab || contentWasEmpty)
                {
                    RebuildNav();
                    RenderActiveTab();
                }

                InvalidateVisual();
                Activate();
                if (!IsActive) { Topmost = true; Topmost = false; Activate(); }

                if (!keepCurrentTab)
                {
                    if (targetTab == 0) RefreshWallpaperThumbnailAsync();
                    if (targetTab <= 4) await RefreshDataAsync();
                    else if (targetTab == 5) await EnsureMaintenanceDataLoadedAsync();
                    else if (targetTab == 7) await EnsureWallpaperDataLoadedAsync();
                }
                else
                {
                    if (targetTab == 0 && (contentWasEmpty || _wallpaperThumb == null))
                        RefreshWallpaperThumbnailAsync();
                    if (targetTab <= 4 && (contentWasEmpty || _engine.LatestSnapshot == null))
                        await RefreshDataAsync();
                    else if (targetTab == 5)
                        await EnsureMaintenanceDataLoadedAsync();
                    else if (targetTab == 7)
                        await EnsureWallpaperDataLoadedAsync();
                }
            }
            catch (Exception ex)
            {
                if (Program.IsFatalWpfRenderException(ex))
                {
                    Program.HandleFatalWpfRenderException("MainWindow.OpenToTab", ex);
                }
                else
                {
                    DiagLog.Swallow("MainWindow.OpenToTab", ex);
                }
            }
        }

        public void OnDesktopChanged()
        {
            if (_isClosed) return;
            if (_activeTab == 1 || _activeTab == 2 || _activeTab == 3 || _engine.LatestSnapshot == null)
            {
                if (_activeTab <= 3) RefreshAfterChange();
                return;
            }
            _loosePlan = _engine.BuildLooseFilePlan();
            UpdateHeaderStats();
            RebuildNav();
            if (_activeTab == 0 || _activeTab == 4) RenderActiveTab();
        }

        private void RefreshAfterChange()
        {
            RefreshDataAsync().SafeFireAndForget("MainWindow.RefreshAfterChange");
        }

        public void RefreshBeautyTabIfActive()
        {
            if (_isClosed) return;
            Dispatcher.BeginInvoke(new Action(delegate
            {
                if (_isClosed) return;
                RebuildNav();
                if (_activeTab == 4 || _activeTab == 9) RenderActiveTab();
            }));
        }

        public void RefreshWallpaperTabIfActive()
        {
            if (_isClosed) return;
            Dispatcher.BeginInvoke(new Action(delegate
            {
                if (_isClosed) return;
                RebuildNav();
                if (_activeTab == 7) RenderActiveTab();
            }));
        }

        private void UpdateNativeWallpaperStatusLive(NativeWallpaperRuntimeStats st)
        {
            if (st == null || !IsVisible || _activeTab != 7) return;
            try
            {
                if (_nativeWpLiveBadge != null && _nativeWpLiveBadgeText != null)
                {
                    if (st.IsRunning && !st.IsPaused)
                    {
                        _nativeWpLiveBadge.Background = UiTheme.BrushHex("#059669", 210);
                        string fpsStr = st.ActualFps > 1.0 ? string.Format(" · {0:0} fps", st.ActualFps) : "";
                        _nativeWpLiveBadgeText.Text = "● 独立 OpenGL 运行中" + fpsStr;
                    }
                    else if (st.IsRunning && st.IsPaused)
                    {
                        _nativeWpLiveBadge.Background = UiTheme.BrushHex("#D97706", 210);
                        _nativeWpLiveBadgeText.Text = "⏸ " + (string.IsNullOrEmpty(st.PauseReason) ? "已暂停 (0% GPU)" : st.PauseReason);
                    }
                    else if (!string.IsNullOrEmpty(st.LastError))
                    {
                        _nativeWpLiveBadge.Background = UiTheme.BrushHex("#DC2626", 210);
                        _nativeWpLiveBadgeText.Text = "⚠ " + st.LastError;
                    }
                    else
                    {
                        _nativeWpLiveBadge.Background = UiTheme.BrushHex("#475569", 185);
                        _nativeWpLiveBadgeText.Text = "○ 未启用（0 MB · 0% GPU）";
                    }
                }
                if (_nativeWpGpuInfoText != null && !string.IsNullOrEmpty(st.RendererInfo))
                {
                    _nativeWpGpuInfoText.Text = "硬件直渲：" + st.RendererInfo + " · 零浏览器子进程 · 自动遮挡休眠";
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("MainWindow.UpdateNativeWallpaperStatusLive", diagEx); }
        }

        public void RefreshZoneTabIfActive()
        {
            if (_isClosed) return;
            Dispatcher.BeginInvoke(new Action(delegate
            {
                if (_isClosed) return;
                if (_activeTab == 0) RenderActiveTab();
            }));
        }

        public void OnDaemonStatusChanged(string summary)
        {
            if (_isClosed) return;
            Dispatcher.BeginInvoke(new Action(delegate
            {
                if (_isClosed) return;
                if (_watchStatusText != null)
                    _watchStatusText.Text = "当前守护状态：" + (summary ?? "");
                if (_activeTab == 6 && !string.IsNullOrEmpty(summary))
                    SetStatus("守护状态：" + summary);
            }));
        }

        private void BuildShell()
        {
            string mode = GlassMode;
            bool day = UiTheme.IsDay(mode);

            // Lume-style ultra-clean frameless architecture:
            // Row 0: Minimal 36px drag titlebar (brand mark left, subtle theme + window controls right)
            // Row 1: Signature Centered Floating Pill Module Bar + Pill Search right (ZERO permanent bulky left sidebar!)
            // Row 2: Contextual slim sub-navigation pills (auto-collapses to 0px on single-view modules)
            // Row 3: Full-bleed spacious content canvas
            // Row 4: Whisper-quiet 22px status footer
            var root = new Grid();
            root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(36) });
            root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(58) });
            root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
            root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(24) });

            // Row 0: Invisible/minimalist Lume titlebar (36px)
            _topBar = new Border
            {
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Padding = new Thickness(18, 0, 10, 0)
            };
            _topBar.MouseLeftButtonDown += delegate(object s, MouseButtonEventArgs ev)
            {
                if (ev.ClickCount == 2)
                {
                    WindowState = (WindowState == WindowState.Maximized) ? WindowState.Normal : WindowState.Maximized;
                }
                else if (ev.ButtonState == MouseButtonState.Pressed)
                {
                    try { DragMove(); } catch (Exception diagEx) { DiagLog.Swallow("MainWindow.BuildShell", diagEx); }
                }
            };

            var topGrid = new Grid();
            topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var brandStack = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            var brandLogoSrc = IconService.GetDeskPilotBrandIcon(48);
            if (brandLogoSrc != null)
            {
                var brandImg = new Image
                {
                    Source = brandLogoSrc,
                    Width = 18,
                    Height = 18,
                    Stretch = Stretch.Uniform,
                    Margin = new Thickness(0, 0, 7, 0),
                    VerticalAlignment = VerticalAlignment.Center
                };
                RenderOptions.SetBitmapScalingMode(brandImg, BitmapScalingMode.Fant);
                brandStack.Children.Add(brandImg);
            }
            _brandTitleText = new TextBlock
            {
                Text = "DeskPilot",
                FontSize = 13,
                FontWeight = FontWeights.SemiBold,
                Foreground = UiTheme.FgSecondary(mode),
                VerticalAlignment = VerticalAlignment.Center,
                Effect = null
            };
            brandStack.Children.Add(_brandTitleText);
            _brandSubText = new TextBlock
            {
                Text = "",
                Visibility = Visibility.Collapsed
            };
            Grid.SetColumn(brandStack, 0);
            topGrid.Children.Add(brandStack);

            _headerStatsText = new TextBlock
            {
                Text = "",
                FontSize = 11,
                Foreground = UiTheme.FgMuted(mode),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
                Effect = null
            };
            Grid.SetColumn(_headerStatsText, 1);
            topGrid.Children.Add(_headerStatsText);

            var titleRight = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            _glassModeBtn = MakeWindowChromeIconBtn(GetThemeIconGeometry(mode), "切换界面主题：深空哑光 ↔ 液态深玻 ↔ 浅蓝极简", false, delegate
            {
                _engine.Config.PanelGlassMode = UiTheme.NextMode(GlassMode);
                _engine.SaveConfig();
                ApplyGlassTheme();
                RebuildNav();
                RenderActiveTab();
                SetStatus("界面主题已切换为：" + UiTheme.ModeDisplayLabel(GlassMode));
            });
            _glassModeBtn.Width = 30;
            _winRefreshBtn = MakeWindowChromeIconBtn("M 10.5,6 A 4.5,4.5 0 1 1 9.2,2.8 M 9.2,1.2 L 9.4,3.3 L 7.3,3.1", "刷新桌面数据", false, async delegate { RefreshWallpaperThumbnailAsync(); await RefreshDataAsync(); });
            _winRefreshBtn.Width = 30;
            _winExitBtn = MakeWindowChromeIconBtn("M 6,1.5 L 6,6 M 3.3,3.1 A 4.2,4.2 0 1 0 8.7,3.1", "彻底退出 DeskPilot", true, delegate { if (_onExitApp != null) _onExitApp(); });
            _winExitBtn.Width = 30;
            _winMinBtn = MakeWindowChromeIconBtn("M 2,6 L 10,6", "最小化", false, delegate { WindowState = WindowState.Minimized; });
            _winMaxBtn = MakeWindowChromeIconBtn("M 2,2 L 10,2 L 10,10 L 2,10 Z", "最大化 / 还原", false, delegate { WindowState = (WindowState == WindowState.Maximized) ? WindowState.Normal : WindowState.Maximized; });
            _winHideBtn = MakeWindowChromeIconBtn("M 2.3,2.3 L 9.7,9.7 M 9.7,2.3 L 2.3,9.7", "隐藏到系统托盘（右键托盘或点电源图标彻底退出）", true, delegate { Hide(); });

            titleRight.Children.Add(_glassModeBtn);
            titleRight.Children.Add(_winRefreshBtn);
            titleRight.Children.Add(_winExitBtn);
            titleRight.Children.Add(new Border { Width = 1, Height = 12, Background = UiTheme.DividerBrush(mode), Margin = new Thickness(6, 0, 6, 0) });
            titleRight.Children.Add(_winMinBtn);
            titleRight.Children.Add(_winMaxBtn);
            titleRight.Children.Add(_winHideBtn);
            Grid.SetColumn(titleRight, 2);
            topGrid.Children.Add(titleRight);

            _topBar.Child = topGrid;
            Grid.SetRow(_topBar, 0);
            root.Children.Add(_topBar);

            // Row 1: Lume Signature Floating Centered Pill Navigation Bar + Pill Search Right
            var toolbarGrid = new Grid { Margin = new Thickness(28, 4, 28, 6) };
            toolbarGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            toolbarGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            toolbarGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            _navStack = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            _pillNavBar = new Border
            {
                CornerRadius = new CornerRadius(23),
                Height = 44,
                Padding = new Thickness(4),
                Background = day ? UiTheme.BrushHex("#E6E7EC") : UiTheme.BrushHex("#161B22"),
                BorderBrush = day ? UiTheme.BrushHex("#D5D7DF") : UiTheme.BrushHex("#FFFFFF", 30),
                BorderThickness = new Thickness(1),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
                Child = _navStack
            };
            Grid.SetColumn(_pillNavBar, 1);
            toolbarGrid.Children.Add(_pillNavBar);

            // Right: Lume floating pill search box (.ModuleSearch)
            _searchWrap = new Border
            {
                CornerRadius = new CornerRadius(19),
                Background = day ? UiTheme.BrushHex("#FFFFFF") : UiTheme.BrushHex("#171A21"),
                BorderBrush = day ? UiTheme.BrushHex("#E1E1E6") : UiTheme.BrushHex("#FFFFFF", 22),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(12, 0, 10, 0),
                Height = 38,
                Width = 210,
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Center
            };
            var searchDock = new DockPanel();
            searchDock.Children.Add(new TextBlock { Text = "🔍", FontSize = 11.5, VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 7, 0), Foreground = UiTheme.FgMuted(mode) });
            _searchClearBtn = new Border
            {
                Width = 18,
                Height = 18,
                CornerRadius = new CornerRadius(9),
                Background = day ? UiTheme.BrushHex("#E2E8F0") : UiTheme.BrushHex("#FFFFFF", 24),
                Cursor = Cursors.Hand,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(4, 0, 0, 0),
                Visibility = Visibility.Collapsed,
                ToolTip = "清空搜索关键词",
                Child = new TextBlock
                {
                    Text = "✕",
                    FontSize = 9.5,
                    Foreground = UiTheme.FgSecondary(mode),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                }
            };
            _searchClearBtn.MouseLeftButtonDown += delegate(object s, MouseButtonEventArgs ev)
            {
                ev.Handled = true;
                ClearGlobalSearch(true);
            };
            DockPanel.SetDock(_searchClearBtn, Dock.Right);
            searchDock.Children.Add(_searchClearBtn);
            _searchBox = new TextBox
            {
                Background = Brushes.Transparent,
                Foreground = UiTheme.FgPrimary(mode),
                CaretBrush = UiTheme.FgAccent(mode),
                BorderThickness = new Thickness(0),
                FontSize = 12,
                VerticalContentAlignment = VerticalAlignment.Center,
                ToolTip = "搜索桌面项目、壁纸、已安装软件或设置功能"
            };
            _searchDebounceTimer = new System.Windows.Threading.DispatcherTimer { Interval = TimeSpan.FromMilliseconds(180) };
            _searchDebounceTimer.Tick += delegate
            {
                _searchDebounceTimer.Stop();
                RenderActiveTab();
            };
            _searchBox.TextChanged += delegate
            {
                _searchQuery = _searchBox.Text.Trim();
                if (_searchClearBtn != null)
                    _searchClearBtn.Visibility = string.IsNullOrEmpty(_searchBox.Text) ? Visibility.Collapsed : Visibility.Visible;
                if (_suppressSearchTextChanged) return;
                _searchDebounceTimer.Stop();
                _searchDebounceTimer.Start();
            };
            searchDock.Children.Add(_searchBox);
            _searchWrap.Child = searchDock;
            Grid.SetColumn(_searchWrap, 2);
            toolbarGrid.Children.Add(_searchWrap);

            Grid.SetRow(toolbarGrid, 1);
            root.Children.Add(toolbarGrid);

            // Row 2: Contextual slim sub-pill strip (full-width aligned: left sub-tabs, right quick actions)
            _subNavBar = new DockPanel
            {
                Margin = new Thickness(28, 0, 28, 8),
                LastChildFill = false
            };
            _subNavHost = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                VerticalAlignment = VerticalAlignment.Center
            };
            _subNavRight = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                VerticalAlignment = VerticalAlignment.Center
            };
            DockPanel.SetDock(_subNavHost, Dock.Left);
            DockPanel.SetDock(_subNavRight, Dock.Right);
            _subNavBar.Children.Add(_subNavHost);
            _subNavBar.Children.Add(_subNavRight);
            Grid.SetRow(_subNavBar, 2);
            root.Children.Add(_subNavBar);

            // Row 3: Full-width spacious main content host (NO bulky left sidebar!)
            _contentHost = new Border
            {
                Background = Brushes.Transparent,
                Padding = new Thickness(28, 4, 28, 8)
            };
            Grid.SetRow(_contentHost, 3);
            root.Children.Add(_contentHost);

            // Row 4: Whisper-quiet status line (no clunky border box)
            _statusBorder = new Border
            {
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Padding = new Thickness(28, 0, 28, 4)
            };
            _statusBarText = new TextBlock
            {
                Text = "就绪",
                FontSize = 10.5,
                Foreground = UiTheme.FgMuted(mode),
                VerticalAlignment = VerticalAlignment.Center,
                Effect = null
            };
            _statusBorder.Child = _statusBarText;
            Grid.SetRow(_statusBorder, 4);
            root.Children.Add(_statusBorder);

            // 3D Sculpted Rounded Jade Outer Shell (true 24px rounded corners + 3D beveled rim + inner dome sheen + floating shadow!)
            _shellClipHost = new Grid();
            _shellSheen = new Border
            {
                Background = UiTheme.JadeTopDomeSheen(mode),
                IsHitTestVisible = false
            };
            _shellClipHost.Children.Add(_shellSheen);
            _shellClipHost.Children.Add(root);
            _shellClipHost.SizeChanged += delegate { UpdateShellClip(); };

            // Invisible edge & corner resize grips on the rounded shell
            AddWindowResizeGrip(_shellClipHost, HorizontalAlignment.Right, VerticalAlignment.Stretch, 6, double.NaN, Cursors.SizeWE, 1, 0);
            AddWindowResizeGrip(_shellClipHost, HorizontalAlignment.Stretch, VerticalAlignment.Bottom, double.NaN, 6, Cursors.SizeNS, 0, 1);
            AddWindowResizeGrip(_shellClipHost, HorizontalAlignment.Right, VerticalAlignment.Bottom, 16, 16, Cursors.SizeNWSE, 1, 1);

            // CRITICAL FOR CRISP FONTS: Put DropShadowEffect ONLY on a sibling backdrop Border (ZERO text children inside it!),
            // NEVER on _shellOuter itself, so WPF keeps 100% razor-sharp ClearType DirectWrite text rendering!
            _windowRootGrid = new Grid { Margin = new Thickness(16) };
            _shellShadowLayer = new Border
            {
                CornerRadius = new CornerRadius(26),
                Background = UiTheme.IsTranslucentDark(mode) ? UiTheme.BrushHex("#0E1118", 76) : UiTheme.ShellWash(mode),
                Effect = UiTheme.WindowShadowFor(mode),
                IsHitTestVisible = false
            };
            _shellOuter = new Border
            {
                CornerRadius = new CornerRadius(26),
                Background = UiTheme.ShellWash(mode),
                BorderBrush = UiTheme.GlassRimHighlight(mode),
                BorderThickness = new Thickness(1.0),
                Child = _shellClipHost
            };
            _windowRootGrid.Children.Add(_shellShadowLayer);
            _windowRootGrid.Children.Add(_shellOuter);

            Content = _windowRootGrid;
            RebuildNav();
        }

        private void AddWindowResizeGrip(Grid host, HorizontalAlignment ha, VerticalAlignment va, double w, double h, Cursor cur, int dxMask, int dyMask)
        {
            var t = new Thumb
            {
                HorizontalAlignment = ha,
                VerticalAlignment = va,
                Opacity = 0,
                Cursor = cur
            };
            if (!double.IsNaN(w)) t.Width = w;
            if (!double.IsNaN(h)) t.Height = h;
            t.DragDelta += delegate(object s, DragDeltaEventArgs e)
            {
                if (WindowState == WindowState.Maximized) return;
                if (dxMask != 0) Width = Math.Max(MinWidth, Width + e.HorizontalChange);
                if (dyMask != 0) Height = Math.Max(MinHeight, Height + e.VerticalChange);
            };
            host.Children.Add(t);
        }

        private static string GetThemeIconGeometry(string mode)
        {
            if (UiTheme.IsDay(mode))
                return "M 6,3.2 A 2.8,2.8 0 1 0 6,8.8 A 2.8,2.8 0 1 0 6,3.2 M 6,0.8 L 6,2.1 M 6,9.9 L 6,11.2 M 0.8,6 L 2.1,6 M 9.9,6 L 11.2,6 M 2.3,2.3 L 3.2,3.2 M 8.8,8.8 L 9.7,9.7 M 9.7,2.3 L 8.8,3.2 M 3.2,8.8 L 2.3,9.7";
            if (UiTheme.IsTranslucentDark(mode))
                return "M 6,1 L 7.4,4.6 L 11,6 L 7.4,7.4 L 6,11 L 4.6,7.4 L 1,6 L 4.6,4.6 Z";
            return "M 9.6,7.4 A 4.4,4.4 0 1 1 4.6,2.4 A 3.4,3.4 0 0 0 9.6,7.4 Z";
        }

        private UIElement BuildChromePathIcon(string geom, Brush stroke)
        {
            return new System.Windows.Shapes.Path
            {
                Data = Geometry.Parse(geom),
                Width = 12,
                Height = 12,
                Stretch = Stretch.Uniform,
                Stroke = stroke,
                StrokeThickness = 1.35,
                StrokeStartLineCap = PenLineCap.Round,
                StrokeEndLineCap = PenLineCap.Round,
                StrokeLineJoin = PenLineJoin.Round,
                SnapsToDevicePixels = true
            };
        }

        private Button MakeWindowChromeIconBtn(string geom, string tip, bool isClose, Action onClick)
        {
            var fg = UiTheme.FgSecondary(GlassMode);
            var btn = new Button
            {
                Content = BuildChromePathIcon(geom, fg),
                Width = 28,
                Height = 26,
                Background = Brushes.Transparent,
                Foreground = fg,
                BorderThickness = new Thickness(0),
                Cursor = Cursors.Hand,
                Margin = new Thickness(2, 0, 0, 0),
                ToolTip = tip,
                Tag = geom
            };
            var tpl = new ControlTemplate(typeof(Button));
            var bd = new FrameworkElementFactory(typeof(Border));
            bd.Name = "bd";
            bd.SetValue(Border.CornerRadiusProperty, new CornerRadius(7));
            bd.SetValue(Border.BackgroundProperty, new TemplateBindingExtension(Button.BackgroundProperty));
            var cp = new FrameworkElementFactory(typeof(ContentPresenter));
            cp.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cp.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            bd.AppendChild(cp);
            tpl.VisualTree = bd;
            var hover = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true };
            hover.Setters.Add(new Setter(Border.BackgroundProperty, UiTheme.BrushHex(isClose ? "#DC2626" : "#FFFFFF", isClose ? (byte)195 : (byte)28), "bd"));
            tpl.Triggers.Add(hover);
            btn.Template = tpl;
            btn.Click += delegate { if (onClick != null) onClick(); };
            return btn;
        }

        private Button MakeWindowChromeBtn(string glyph, string tip, bool isClose, Action onClick)
        {
            var btn = new Button
            {
                Content = glyph,
                Width = 28,
                Height = 26,
                Background = Brushes.Transparent,
                Foreground = UiTheme.FgPrimary(GlassMode),
                BorderThickness = new Thickness(0),
                FontSize = 11.5,
                Cursor = Cursors.Hand,
                Margin = new Thickness(2, 0, 0, 0),
                ToolTip = tip
            };
            var tpl = new ControlTemplate(typeof(Button));
            var bd = new FrameworkElementFactory(typeof(Border));
            bd.Name = "bd";
            bd.SetValue(Border.CornerRadiusProperty, new CornerRadius(7));
            bd.SetValue(Border.BackgroundProperty, new TemplateBindingExtension(Button.BackgroundProperty));
            var cp = new FrameworkElementFactory(typeof(ContentPresenter));
            cp.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cp.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            bd.AppendChild(cp);
            tpl.VisualTree = bd;
            var hover = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true };
            hover.Setters.Add(new Setter(Border.BackgroundProperty, UiTheme.BrushHex(isClose ? "#DC2626" : "#FFFFFF", isClose ? (byte)190 : (byte)36), "bd"));
            tpl.Triggers.Add(hover);
            btn.Template = tpl;
            btn.Click += delegate { if (onClick != null) onClick(); };
            return btn;
        }
    }
}