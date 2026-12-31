using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Interop;
using System.Windows.Media;

namespace DeskPilot
{
    public static partial class Program
    {
        private static bool _isConsoleHostProcess;
        private static bool _forceSoftwareRender;
        private static ConsoleHostIpcServer _ipcServer;
        private static Mutex _consoleHostMutex;
        private static Process _consoleChildProc;
        private static readonly object _consoleSpawnLock = new object();
        private static long _lastConsoleSpawnTicks;
        private static readonly object _consoleLifecycleLock = new object();
        private static bool _consoleHostShuttingDown;
        private static bool _consoleShutdownInProgress;
        private static bool _consoleForcedShutdownRequested;
        private static int _consolePendingOpenOps;
        private static readonly object _liveSpatialLock = new object();
        private static readonly Dictionary<string, long> _lastLiveSpatialTicks = new Dictionary<string, long>(StringComparer.OrdinalIgnoreCase);
        private static readonly object _consoleSaveIpcLock = new object();
        private static Task _consoleSaveIpcChain = Task.CompletedTask;

        private static bool IsConsoleHostShuttingDown()
        {
            lock (_consoleLifecycleLock)
            {
                return _consoleHostShuttingDown;
            }
        }

        private static Task GetPendingConsoleSavesSnapshot()
        {
            lock (_consoleSaveIpcLock)
            {
                return _consoleSaveIpcChain ?? Task.CompletedTask;
            }
        }

        private static async Task WaitPendingConsoleSavesAsync(int timeoutMs = 1500)
        {
            int budgetMs = Math.Max(50, timeoutMs);
            var sw = Stopwatch.StartNew();
            while (true)
            {
                Task pending = GetPendingConsoleSavesSnapshot();
                if (pending.IsCompleted) return;
                int remaining = budgetMs - (int)sw.ElapsedMilliseconds;
                if (remaining <= 0) return;
                try
                {
                    var finished = await Task.WhenAny(pending, Task.Delay(remaining)).ConfigureAwait(false);
                    if (!ReferenceEquals(finished, pending)) return;
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("Program.ConsoleHost.WaitPendingConsoleSaves", diagEx);
                    return;
                }
            }
        }

        private static Task EnqueueConsoleSaveAndIpcAsync(string pipeName, ConsoleIpcMessage msg, int timeoutMs = 200)
        {
            if (IsConsoleHostShuttingDown() || msg == null) return Task.CompletedTask;
            lock (_consoleSaveIpcLock)
            {
                _consoleSaveIpcChain = _consoleSaveIpcChain.ContinueWith(_ =>
                {
                    try
                    {
                        if (_engine != null) _engine.SaveConfig();
                    }
                    catch (Exception diagEx)
                    {
                        DiagLog.Swallow("Program.ConsoleHost.SerializedSaveConfig", diagEx);
                    }
                    try
                    {
                        ConsoleHostIpc.Send(pipeName, msg, timeoutMs);
                    }
                    catch (Exception diagEx)
                    {
                        DiagLog.Swallow("Program.ConsoleHost.SerializedIpcSend", diagEx);
                    }
                }, CancellationToken.None, TaskContinuationOptions.None, TaskScheduler.Default);
                return _consoleSaveIpcChain;
            }
        }

        internal static bool IsConsoleHostProcess
        {
            get { return _isConsoleHostProcess; }
        }

        internal static bool HasActiveConsoleAuxiliaryWindows()
        {
            if (ScreenshotCaptureOverlayWindow.IsCapturing) return true;
            if (_translatePopups.Count > 0) return true;
            return false;
        }

        internal static void ScheduleConsoleIdleCheckIfNeeded()
        {
            if (IsConsoleHostShuttingDown() || _reallyExiting) return;
            if (_mainWindow == null || _mainWindow.IsVisible) return;
            if (HasActiveConsoleAuxiliaryWindows()) return;
            _mainWindow.ScheduleConsoleIdleCheck();
        }

        internal static void RequestHostRefreshGlass()
        {
            if (IsConsoleHostShuttingDown()) return;
            ConsoleHostIpc.SendAsync(
                ConsoleHostIpc.GetResidentPipeName(),
                new ConsoleIpcMessage { Command = ConsoleIpcCommand.ConfigChanged, Action = "refresh_glass" },
                200);
        }

        internal static void NotifyLiveSpatial(string action, double value)
        {
            NotifyLiveSpatial(action, value.ToString(CultureInfo.InvariantCulture));
        }

        internal static void NotifyLiveSpatial(string action, string value)
        {
            if (IsConsoleHostShuttingDown() || string.IsNullOrWhiteSpace(action)) return;
            string act = action.Trim().ToLowerInvariant();
            string rawVal = (value ?? "").Trim();

            // Discrete toggles/modes must never be dropped by drag throttling; continuous slider actions throttle to ~60Hz (16ms).
            bool isDiscrete = act == "show_seams"
                || act == "show_headers"
                || act == "fold_enabled"
                || act == "hover_flatten"
                || act == "fold_mode";
            if (!isDiscrete)
            {
                long now = Stopwatch.GetTimestamp();
                lock (_liveSpatialLock)
                {
                    if (_lastLiveSpatialTicks.TryGetValue(act, out long lastTicks)
                        && (now - lastTicks) * 1000.0 / Stopwatch.Frequency < 16.0)
                    {
                        return;
                    }
                    _lastLiveSpatialTicks[act] = now;
                }
            }

            double numericVal = 0.0;
            if (double.TryParse(rawVal, NumberStyles.Float, CultureInfo.InvariantCulture, out double parsedNum))
            {
                numericVal = parsedNum;
            }
            else if (bool.TryParse(rawVal, out bool parsedBool))
            {
                numericVal = parsedBool ? 1.0 : 0.0;
            }
            else if (act == "fold_mode")
            {
                numericVal = string.Equals(rawVal, "trifold", StringComparison.OrdinalIgnoreCase) ? 1.0 : 0.0;
            }

            ConsoleHostIpc.SendAsync(
                ConsoleHostIpc.GetResidentPipeName(),
                new ConsoleIpcMessage
                {
                    Command = ConsoleHostIpc.LiveSpatial,
                    Action = act,
                    Value = numericVal,
                    Arg0 = rawVal
                },
                100);
        }

        private static void StartResidentIpcServer()
        {
            if (_ipcServer != null) return;
            try
            {
                _ipcServer = new ConsoleHostIpcServer(ConsoleHostIpc.GetResidentPipeName(), HandleResidentIpcMessage);
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("Program.StartResidentIpcServer", diagEx);
            }
        }

        private static void StopResidentIpcAndChild()
        {
            try
            {
                bool hasChild = false;
                lock (_consoleSpawnLock)
                {
                    hasChild = _consoleChildProc != null && !_consoleChildProc.HasExited;
                }
                if (hasChild)
                {
                    ConsoleHostIpc.Send(
                        ConsoleHostIpc.GetConsoleChildPipeName(),
                        new ConsoleIpcMessage { Command = ConsoleIpcCommand.ExitAll },
                        150);
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.StopResidentIpcAndChild", diagEx); }

            lock (_consoleSpawnLock)
            {
                if (_consoleChildProc != null)
                {
                    try
                    {
                        if (!_consoleChildProc.HasExited)
                            _consoleChildProc.WaitForExit(350);
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.WaitChildExit", diagEx); }
                    try { _consoleChildProc.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.DisposeChild", diagEx); }
                    _consoleChildProc = null;
                }
            }

            if (_ipcServer != null)
            {
                try { _ipcServer.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.DisposeIpc", diagEx); }
                _ipcServer = null;
            }
        }

        private static ConsoleIpcResponse HandleResidentIpcMessage(ConsoleIpcMessage msg)
        {
            if (msg == null || _reallyExiting)
                return new ConsoleIpcResponse { Ok = false, Message = "Exiting" };

            string cmd = msg.Command ?? "";
            if (string.Equals(cmd, ConsoleIpcCommand.OpenTab, StringComparison.OrdinalIgnoreCase)
                || string.Equals(cmd, ConsoleIpcCommand.Activate, StringComparison.OrdinalIgnoreCase))
            {
                int tab = (msg.TabIndex < 0) ? -1 : ((msg.TabIndex <= 10) ? msg.TabIndex : 0);
                if (Application.Current != null)
                {
                    Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (tab < 0)
                        {
                            if (_mainWindow != null) _mainWindow.RestoreToCurrentTab();
                            else LaunchOrWakeConsoleChild(-1);
                        }
                        else
                        {
                            OpenConsoleWindowToTab(tab);
                        }
                    }));
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.ExitAll, StringComparison.OrdinalIgnoreCase))
            {
                if (Application.Current != null)
                {
                    Application.Current.Dispatcher.BeginInvoke(new Action(ExitApplication));
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.TriggerScreenshotTranslate, StringComparison.OrdinalIgnoreCase))
            {
                if (Application.Current != null)
                {
                    Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                    {
                        TriggerScreenshotTranslate(false);
                    }));
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.SyncTranslateHotkey, StringComparison.OrdinalIgnoreCase))
            {
                if (_engine != null) _engine.ReloadConfig();
                if (Application.Current != null)
                {
                    Application.Current.Dispatcher.BeginInvoke(new Action(SyncTranslateHotkey));
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.ConfigChanged, StringComparison.OrdinalIgnoreCase))
            {
                if (_engine != null) _engine.ReloadConfig();
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.SyncZones, StringComparison.OrdinalIgnoreCase))
            {
                if (_engine != null) _engine.ReloadConfig();
                SyncDesktopZoneFrames();
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.SyncBeauty, StringComparison.OrdinalIgnoreCase))
            {
                if (_engine != null) _engine.ReloadConfig();
                SyncBeautyModules();
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.RefreshTray, StringComparison.OrdinalIgnoreCase))
            {
                if (_engine != null) _engine.ReloadConfig();
                if (Application.Current != null)
                {
                    Application.Current.Dispatcher.BeginInvoke(new Action(RebuildTrayMenu));
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.LiveDock, StringComparison.OrdinalIgnoreCase))
            {
                string act = msg.Action ?? "";
                if (string.Equals(act, "tilt", StringComparison.OrdinalIgnoreCase))
                {
                    if (_engine != null && _engine.Config != null && _engine.Config.Dock != null)
                        _engine.Config.Dock.TiltAngleDeg = msg.Value;
                    DockBarWindow.UpdateTiltActiveInstance(msg.Value);
                }
                else
                {
                    if (_engine != null) _engine.ReloadConfig();
                    if (string.Equals(act, "reposition", StringComparison.OrdinalIgnoreCase))
                        DockBarWindow.RepositionActiveInstance();
                    else
                        DockBarWindow.RefreshActiveInstance();
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.LiveTopBar, StringComparison.OrdinalIgnoreCase))
            {
                string act = msg.Action ?? "";
                if (string.Equals(act, "tilt", StringComparison.OrdinalIgnoreCase))
                {
                    if (_engine != null && _engine.Config != null && _engine.Config.TopSystemBar != null)
                        _engine.Config.TopSystemBar.TiltAngleDeg = msg.Value;
                    TopSystemBarWindow.UpdateTiltActiveInstance(msg.Value);
                }
                else
                {
                    if (_engine != null) _engine.ReloadConfig();
                    if (string.Equals(act, "reposition", StringComparison.OrdinalIgnoreCase))
                        TopSystemBarWindow.RepositionActiveInstance();
                    else
                        TopSystemBarWindow.RefreshActiveInstance();
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.LiveSpatial, StringComparison.OrdinalIgnoreCase))
            {
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.TaskbarAction, StringComparison.OrdinalIgnoreCase))
            {
                if (_engine != null) _engine.ReloadConfig();
                if (_taskbarBeautifier != null)
                {
                    string act = msg.Action ?? "";
                    if (string.Equals(act, "restore", StringComparison.OrdinalIgnoreCase))
                        _taskbarBeautifier.RestoreNativeTaskbar();
                    else if (string.Equals(act, "sync", StringComparison.OrdinalIgnoreCase))
                        _taskbarBeautifier.SyncWithConfigAsync();
                    else
                        _taskbarBeautifier.NotifyConfigChanged();
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.DaemonAction, StringComparison.OrdinalIgnoreCase))
            {
                string act = msg.Action ?? "";
                if (string.Equals(act, "summary", StringComparison.OrdinalIgnoreCase))
                {
                    return new ConsoleIpcResponse
                    {
                        Ok = true,
                        Message = _daemon != null ? (_daemon.LastActivitySummary ?? "未启动") : "未启动"
                    };
                }
                if (_engine != null) _engine.ReloadConfig();
                if (_daemon != null)
                {
                    if (string.Equals(act, "cooldown", StringComparison.OrdinalIgnoreCase))
                        _daemon.ApplyLiveCooldown();
                    else if (string.Equals(act, "trigger", StringComparison.OrdinalIgnoreCase))
                        _daemon.TriggerCheckNow();
                    else
                        _daemon.StartOrRestart();
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.NativeWallpaperAction, StringComparison.OrdinalIgnoreCase))
            {
                string act = msg.Action ?? "";
                if (string.Equals(act, "stats", StringComparison.OrdinalIgnoreCase))
                {
                    var st = _nativeWallpaper != null ? _nativeWallpaper.GetStats() : new NativeWallpaperRuntimeStats();
                    return new ConsoleIpcResponse
                    {
                        Ok = true,
                        PayloadJson = ConsoleHostIpc.SerializePayload(st)
                    };
                }
                if (_engine != null) _engine.ReloadConfig();
                if (_nativeWallpaper != null)
                {
                    if (string.Equals(act, "pause", StringComparison.OrdinalIgnoreCase))
                        _nativeWallpaper.SetManualPaused(true);
                    else if (string.Equals(act, "resume", StringComparison.OrdinalIgnoreCase))
                        _nativeWallpaper.SetManualPaused(false);
                    else if (string.Equals(act, "stop_for_we", StringComparison.OrdinalIgnoreCase))
                        _nativeWallpaper.Stop(false);
                    else if (_engine != null && _engine.Config != null)
                        _nativeWallpaper.ApplyConfigLive(_engine.Config.NativeWallpaper);
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            return new ConsoleIpcResponse { Ok = false, Message = "Unknown command: " + cmd };
        }

        private static bool IsConsoleChildAliveLocked()
        {
            if (_consoleChildProc == null) return false;
            try
            {
                if (_consoleChildProc.HasExited)
                {
                    try { _consoleChildProc.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.DisposeExitedChild", diagEx); }
                    _consoleChildProc = null;
                    return false;
                }
                return true;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("Program.ConsoleHost.CheckChildAlive", diagEx);
                try { _consoleChildProc.Dispose(); } catch (Exception disposeEx) { DiagLog.Swallow("Program.ConsoleHost.DisposeFaultedChild", disposeEx); }
                _consoleChildProc = null;
                return false;
            }
        }

        private static void NotifyConsoleChildIfRunning(ConsoleIpcMessage msg)
        {
            if (msg == null || _reallyExiting) return;
            bool running;
            lock (_consoleSpawnLock)
            {
                running = IsConsoleChildAliveLocked();
            }
            if (!running) return;
            ConsoleHostIpc.SendAsync(ConsoleHostIpc.GetConsoleChildPipeName(), msg, 150);
        }

        private static void LaunchOrWakeConsoleChild(int tabIndex, ConsoleIpcMessage customMsg = null)
        {
            if (_reallyExiting) return;
            bool keepCurrentTab = tabIndex < 0;
            int launchTab = (tabIndex >= 0 && tabIndex <= 10) ? tabIndex : 0;
            int ipcTab = keepCurrentTab ? -1 : launchTab;
            MarkConsoleOpenRequested(launchTab);

            if (_mainWindow != null)
            {
                if (customMsg != null && string.Equals(customMsg.Command, ConsoleIpcCommand.OpenTranslateText, StringComparison.OrdinalIgnoreCase))
                    _mainWindow.OpenTranslateWithText(customMsg.Arg0, customMsg.Arg1);
                else if (keepCurrentTab)
                    _mainWindow.RestoreToCurrentTab();
                else
                    _mainWindow.OpenToTab(launchTab);
                return;
            }

            Task.Run(delegate
            {
                if (_reallyExiting) return;
                string childPipe = ConsoleHostIpc.GetConsoleChildPipeName();
                var payload = customMsg ?? new ConsoleIpcMessage { Command = ConsoleIpcCommand.OpenTab, TabIndex = ipcTab };
                var resp = ConsoleHostIpc.Send(childPipe, payload, 120);
                if (resp != null && resp.Ok) return;

                bool waitExistingBoot = false;
                lock (_consoleSpawnLock)
                {
                    if (_reallyExiting) return;
                    if (IsConsoleChildAliveLocked())
                    {
                        double ageSec = (Stopwatch.GetTimestamp() - _lastConsoleSpawnTicks) / (double)Stopwatch.Frequency;
                        if (ageSec >= 0.0 && ageSec < 3.0)
                            waitExistingBoot = true;
                    }

                    if (!waitExistingBoot)
                    {
                        try
                        {
                            string exePath = Environment.ProcessPath;
                            if (string.IsNullOrEmpty(exePath) || !File.Exists(exePath)) return;
                            int ownPid;
                            using (var cur = Process.GetCurrentProcess()) { ownPid = cur.Id; }
                            string args = ConsoleLaunchOptions.BuildConsoleHostArguments(launchTab, ownPid, _forceSoftwareRender);
                            var psi = new ProcessStartInfo
                            {
                                FileName = exePath,
                                Arguments = args,
                                UseShellExecute = false,
                                WorkingDirectory = Path.GetDirectoryName(exePath)
                            };
                            _consoleChildProc = Process.Start(psi);
                            _lastConsoleSpawnTicks = Stopwatch.GetTimestamp();
                        }
                        catch (Exception diagEx)
                        {
                            DiagLog.Swallow("Program.LaunchOrWakeConsoleChild", diagEx);
                            return;
                        }
                    }
                }

                if (waitExistingBoot || customMsg != null)
                {
                    for (int attempt = 0; attempt < 15 && !_reallyExiting; attempt++)
                    {
                        Thread.Sleep(120);
                        var retry = ConsoleHostIpc.Send(childPipe, payload, 150);
                        if (retry != null && retry.Ok) return;
                    }
                }
            });
        }

        private static ConsoleIpcMessage BuildConsoleWakeMessage(ConsoleLaunchOptions opts)
        {
            if (opts != null && opts.ScreenshotTranslate)
                return new ConsoleIpcMessage { Command = ConsoleIpcCommand.TriggerScreenshotTranslate };
            if (opts != null && opts.RadialMenu)
                return new ConsoleIpcMessage { Command = ConsoleIpcCommand.TriggerRadialMenu };
            int targetTab = (opts == null || opts.OpenTab < 0) ? -1 : ((opts.OpenTab <= 10) ? opts.OpenTab : 0);
            return new ConsoleIpcMessage { Command = ConsoleIpcCommand.OpenTab, TabIndex = targetTab };
        }

        private static bool TryAcquireConsoleHostMutexWithRetry(ConsoleLaunchOptions opts)
        {
            string mutexName = "Global\\DeskPilot_ConsoleHost_" + ConsoleHostIpc.SanitizePipeUser(Environment.UserName);
            string childPipe = ConsoleHostIpc.GetConsoleChildPipeName();
            ConsoleIpcMessage wakeMsg = BuildConsoleWakeMessage(opts);

            const int maxRetries = 25;
            for (int attempt = 0; attempt <= maxRetries; attempt++)
            {
                bool createdNew;
                Mutex mtx = new Mutex(true, mutexName, out createdNew);
                if (createdNew)
                {
                    lock (_consoleLifecycleLock)
                    {
                        _consoleHostMutex = mtx;
                    }
                    return true;
                }

                bool acquiredExisting = false;
                try
                {
                    acquiredExisting = mtx.WaitOne(0, false);
                }
                catch (AbandonedMutexException)
                {
                    acquiredExisting = true;
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("Program.ConsoleHost.WaitDuplicateMutex", diagEx);
                }

                if (acquiredExisting)
                {
                    lock (_consoleLifecycleLock)
                    {
                        _consoleHostMutex = mtx;
                    }
                    return true;
                }

                try { mtx.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.DisposeDuplicateMutex", diagEx); }

                var resp = ConsoleHostIpc.Send(childPipe, wakeMsg, attempt == 0 ? 250 : 150);
                if (resp != null && resp.Ok)
                {
                    return false;
                }

                if (attempt < maxRetries)
                {
                    Thread.Sleep(60);
                }
            }

            return false;
        }

        private static void RunConsoleHostMode(ConsoleLaunchOptions opts)
        {
            if (!TryAcquireConsoleHostMutexWithRetry(opts))
            {
                return;
            }

            _isConsoleHostProcess = true;
            lock (_consoleLifecycleLock)
            {
                _consoleHostShuttingDown = false;
                _consoleShutdownInProgress = false;
                _consoleForcedShutdownRequested = false;
                _consolePendingOpenOps = 0;
            }

            if (opts.SoftwareRender)
            {
                try { System.Windows.Media.RenderOptions.ProcessRenderMode = RenderMode.SoftwareOnly; } catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.SoftwareRender", diagEx); }
            }

            Process parentProc = null;
            if (opts.ParentPid > 0)
            {
                try
                {
                    parentProc = Process.GetProcessById(opts.ParentPid);
                    if (parentProc == null || parentProc.HasExited)
                    {
                        if (parentProc != null) parentProc.Dispose();
                        ReleaseConsoleHostMutex();
                        return;
                    }
                    NativeWallpaperRustRunner.KnownResidentHostPid = opts.ParentPid;
                }
                catch
                {
                    ReleaseConsoleHostMutex();
                    return;
                }
            }

            var app = new Application { ShutdownMode = ShutdownMode.OnExplicitShutdown };
            app.SessionEnding += delegate { ShutdownConsoleHostProcess(false); };

            AppDomain.CurrentDomain.UnhandledException += delegate(object s, UnhandledExceptionEventArgs e)
            {
                LogCrash("ConsoleHost.UnhandledException", e.ExceptionObject as Exception);
            };
            app.DispatcherUnhandledException += delegate(object s, System.Windows.Threading.DispatcherUnhandledExceptionEventArgs e)
            {
                LogCrash("ConsoleHost.DispatcherUnhandledException", e.Exception);
                e.Handled = true;
            };
            TaskScheduler.UnobservedTaskException += delegate(object s, UnobservedTaskExceptionEventArgs e)
            {
                LogCrash("ConsoleHost.UnobservedTaskException", e.Exception);
                e.SetObserved();
            };

            if (parentProc != null)
            {
                Task.Run(delegate
                {
                    try { parentProc.WaitForExit(); }
                    catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.WaitParentExit", diagEx); }
                    finally
                    {
                        try { parentProc.Dispose(); } catch (Exception disposeEx) { DiagLog.Swallow("Program.ConsoleHost.DisposeParent", disposeEx); }
                    }
                    if (!IsConsoleHostShuttingDown() && Application.Current != null)
                    {
                        Application.Current.Dispatcher.BeginInvoke(new Action(delegate { ShutdownConsoleHostProcess(false); }));
                    }
                });
            }

            _engine = new DesktopEngine();
            string residentPipe = ConsoleHostIpc.GetResidentPipeName();

            long lastLiveDockTiltTicks = 0;
            DockBarWindow.ExternalLiveSyncHandler = delegate(string action, double val)
            {
                if (IsConsoleHostShuttingDown()) return;
                if (string.Equals(action, "tilt", StringComparison.OrdinalIgnoreCase))
                {
                    long now = Stopwatch.GetTimestamp();
                    if ((now - lastLiveDockTiltTicks) * 1000.0 / Stopwatch.Frequency < 16.0) return;
                    lastLiveDockTiltTicks = now;
                    ConsoleHostIpc.SendAsync(residentPipe, new ConsoleIpcMessage
                    {
                        Command = ConsoleIpcCommand.LiveDock,
                        Action = "tilt",
                        Value = val
                    }, 100);
                    return;
                }
                EnqueueConsoleSaveAndIpcAsync(residentPipe, new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.LiveDock,
                    Action = action ?? "refresh",
                    Value = val
                }, 150);
            };

            long lastLiveTopTiltTicks = 0;
            TopSystemBarWindow.ExternalLiveSyncHandler = delegate(string action, double val)
            {
                if (IsConsoleHostShuttingDown()) return;
                if (string.Equals(action, "tilt", StringComparison.OrdinalIgnoreCase))
                {
                    long now = Stopwatch.GetTimestamp();
                    if ((now - lastLiveTopTiltTicks) * 1000.0 / Stopwatch.Frequency < 16.0) return;
                    lastLiveTopTiltTicks = now;
                    ConsoleHostIpc.SendAsync(residentPipe, new ConsoleIpcMessage
                    {
                        Command = ConsoleIpcCommand.LiveTopBar,
                        Action = "tilt",
                        Value = val
                    }, 100);
                    return;
                }
                EnqueueConsoleSaveAndIpcAsync(residentPipe, new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.LiveTopBar,
                    Action = action ?? "refresh",
                    Value = val
                }, 150);
            };

            _mainWindow = new MainWindow(
                _engine,
                null,
                null,
                null,
                delegate
                {
                    ConsoleHostIpc.Send(residentPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.ExitAll }, 250);
                    ShutdownConsoleHostProcess(false);
                },
                delegate
                {
                    EnqueueConsoleSaveAndIpcAsync(residentPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.RefreshTray }, 200);
                },
                delegate
                {
                    EnqueueConsoleSaveAndIpcAsync(residentPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.SyncZones }, 200);
                },
                delegate
                {
                    EnqueueConsoleSaveAndIpcAsync(residentPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.SyncBeauty }, 200);
                },
                delegate
                {
                    TriggerScreenshotTranslate(true);
                },
                delegate
                {
                    EnqueueConsoleSaveAndIpcAsync(residentPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.SyncTranslateHotkey }, 1200);
                },
                delegate
                {
                    ShutdownConsoleHostProcess(true);
                });

            _mainWindow.OnConsoleTaskbarAction = delegate(string action)
            {
                if (IsConsoleHostShuttingDown()) return;
                EnqueueConsoleSaveAndIpcAsync(residentPipe, new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.TaskbarAction,
                    Action = action ?? "notify"
                }, 200);
            };
            _mainWindow.OnConsoleDaemonAction = delegate(string action)
            {
                if (IsConsoleHostShuttingDown()) return;
                EnqueueConsoleSaveAndIpcAsync(residentPipe, new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.DaemonAction,
                    Action = action ?? "restart"
                }, 200);
            };
            _mainWindow.OnConsoleQueryDaemonSummary = delegate
            {
                var r = ConsoleHostIpc.Send(residentPipe, new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.DaemonAction,
                    Action = "summary"
                }, 150);
                return (r != null && r.Ok && !string.IsNullOrEmpty(r.Message)) ? r.Message : "后台守护运行中";
            };
            _mainWindow.OnConsoleNativeWallpaperActionAsync = delegate(string action)
            {
                if (IsConsoleHostShuttingDown()) return Task.CompletedTask;
                var m = new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.NativeWallpaperAction,
                    Action = action ?? "apply"
                };
                int timeoutMs = string.Equals(action, "stop_for_we", StringComparison.OrdinalIgnoreCase) ? 600 : 200;
                return EnqueueConsoleSaveAndIpcAsync(residentPipe, m, timeoutMs);
            };
            _mainWindow.OnConsoleNativeWallpaperAction = delegate(string action)
            {
                if (_mainWindow.OnConsoleNativeWallpaperActionAsync != null)
                    _mainWindow.OnConsoleNativeWallpaperActionAsync(action);
            };
            _mainWindow.OnConsoleQueryNativeWallpaperStats = delegate
            {
                var r = ConsoleHostIpc.Send(residentPipe, new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.NativeWallpaperAction,
                    Action = "stats"
                }, 150);
                if (r != null && r.Ok && !string.IsNullOrEmpty(r.PayloadJson))
                {
                    try
                    {
                        var st = ConsoleHostIpc.DeserializePayload<NativeWallpaperRuntimeStats>(r.PayloadJson);
                        if (st != null) return st;
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.DeserializeStats", diagEx); }
                }
                return new NativeWallpaperRuntimeStats();
            };

            _mainWindow.Closing += delegate(object sender, System.ComponentModel.CancelEventArgs e)
            {
                if (IsConsoleHostShuttingDown()) return;
                e.Cancel = true;
                _mainWindow.Hide();
            };

            _ipcServer = new ConsoleHostIpcServer(ConsoleHostIpc.GetConsoleChildPipeName(), HandleConsoleChildIpcMessage);

            if (opts.ScreenshotTranslate)
            {
                Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                {
                    if (!IsConsoleHostShuttingDown())
                        TriggerScreenshotTranslate(false);
                }));
            }
            else if (opts.RadialMenu)
            {
                Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                {
                    if (!IsConsoleHostShuttingDown())
                        TriggerRadialMenuNow();
                }));
            }
            else
            {
                int initialTab = (opts.OpenTab >= 0 && opts.OpenTab <= 10) ? opts.OpenTab : 0;
                _mainWindow.OpenToTab(initialTab);
            }

            try
            {
                app.Run();
            }
            finally
            {
                ShutdownConsoleHostCleanup();
            }
        }

        private static ConsoleIpcResponse TryDispatchConsoleWakeOperation(Action<MainWindow> uiAction, string diagTag)
        {
            var app = Application.Current;
            MainWindow win;
            lock (_consoleLifecycleLock)
            {
                if (_consoleHostShuttingDown || _consoleForcedShutdownRequested || app == null || _mainWindow == null)
                    return new ConsoleIpcResponse { Ok = false, Message = "exiting" };
                if (app.Dispatcher.HasShutdownStarted || app.Dispatcher.HasShutdownFinished)
                    return new ConsoleIpcResponse { Ok = false, Message = "exiting" };
                _consolePendingOpenOps++;
                win = _mainWindow;
            }

            try
            {
                var op = app.Dispatcher.BeginInvoke(new Action(delegate
                {
                    try
                    {
                        if (IsConsoleHostShuttingDown()) return;
                        win.CancelPendingIdleRelease();
                        uiAction(win);
                    }
                    catch (Exception diagEx)
                    {
                        DiagLog.Swallow(diagTag, diagEx);
                    }
                    finally
                    {
                        lock (_consoleLifecycleLock)
                        {
                            if (_consolePendingOpenOps > 0) _consolePendingOpenOps--;
                        }
                    }
                }));
                if (op == null || op.Status == System.Windows.Threading.DispatcherOperationStatus.Aborted)
                {
                    lock (_consoleLifecycleLock)
                    {
                        if (_consolePendingOpenOps > 0) _consolePendingOpenOps--;
                    }
                    return new ConsoleIpcResponse { Ok = false, Message = "exiting" };
                }
                return new ConsoleIpcResponse { Ok = true };
            }
            catch (Exception diagEx)
            {
                lock (_consoleLifecycleLock)
                {
                    if (_consolePendingOpenOps > 0) _consolePendingOpenOps--;
                }
                DiagLog.Swallow(diagTag, diagEx);
                return new ConsoleIpcResponse { Ok = false, Message = "exiting" };
            }
        }

        private static ConsoleIpcResponse HandleConsoleChildIpcMessage(ConsoleIpcMessage msg)
        {
            if (msg == null)
                return new ConsoleIpcResponse { Ok = false };

            if (IsConsoleHostShuttingDown())
                return new ConsoleIpcResponse { Ok = false, Message = "exiting" };

            string cmd = msg.Command ?? "";
            var app = Application.Current;
            if (app == null || _mainWindow == null)
                return new ConsoleIpcResponse { Ok = false, Message = "exiting" };

            if (string.Equals(cmd, ConsoleIpcCommand.ExitAll, StringComparison.OrdinalIgnoreCase))
            {
                app.Dispatcher.BeginInvoke(new Action(delegate { ShutdownConsoleHostProcess(false); }));
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.OpenTab, StringComparison.OrdinalIgnoreCase)
                || string.Equals(cmd, ConsoleIpcCommand.Activate, StringComparison.OrdinalIgnoreCase))
            {
                int tab = (msg.TabIndex < 0) ? -1 : ((msg.TabIndex <= 10) ? msg.TabIndex : 0);
                return TryDispatchConsoleWakeOperation(delegate(MainWindow win)
                {
                    if (_engine != null) _engine.ReloadConfig();
                    if (tab < 0)
                        win.RestoreToCurrentTab();
                    else
                        win.OpenToTab(tab);
                }, "Program.ConsoleHost.HandleOpenTab");
            }

            if (string.Equals(cmd, ConsoleIpcCommand.TriggerScreenshotTranslate, StringComparison.OrdinalIgnoreCase))
            {
                return TryDispatchConsoleWakeOperation(delegate
                {
                    TriggerScreenshotTranslate(false);
                }, "Program.ConsoleHost.HandleScreenshotTranslate");
            }

            if (string.Equals(cmd, ConsoleIpcCommand.TriggerRadialMenu, StringComparison.OrdinalIgnoreCase))
            {
                return TryDispatchConsoleWakeOperation(delegate
                {
                    TriggerRadialMenuNow();
                }, "Program.ConsoleHost.HandleRadialMenu");
            }

            if (string.Equals(cmd, ConsoleIpcCommand.OpenTranslateText, StringComparison.OrdinalIgnoreCase))
            {
                string srcText = msg.Arg0 ?? "";
                string trText = msg.Arg1 ?? "";
                return TryDispatchConsoleWakeOperation(delegate(MainWindow win)
                {
                    win.OpenTranslateWithText(srcText, trText);
                }, "Program.ConsoleHost.HandleOpenTranslateText");
            }

            if (string.Equals(cmd, ConsoleIpcCommand.RecordTranslateHistory, StringComparison.OrdinalIgnoreCase))
            {
                var hist = ConsoleHostIpc.DeserializePayload<TranslateHistoryItem>(msg.PayloadJson);
                if (hist != null)
                {
                    app.Dispatcher.BeginInvoke(new Action(delegate
                    {
                        if (!IsConsoleHostShuttingDown() && _mainWindow != null)
                            _mainWindow.RecordTranslateHistory(hist);
                    }));
                }
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.NotifyDesktopChanged, StringComparison.OrdinalIgnoreCase))
            {
                app.Dispatcher.BeginInvoke(new Action(delegate
                {
                    if (IsConsoleHostShuttingDown() || _mainWindow == null) return;
                    if (_mainWindow.IsBlueprintDragging) return;
                    if (_engine != null) _engine.ReloadConfig();
                    if (_mainWindow.IsVisible)
                        _mainWindow.OnDesktopChanged();
                }));
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.NotifyDaemonStatus, StringComparison.OrdinalIgnoreCase))
            {
                string summary = msg.Arg0 ?? "";
                app.Dispatcher.BeginInvoke(new Action(delegate
                {
                    if (!IsConsoleHostShuttingDown() && _mainWindow != null)
                        _mainWindow.OnDaemonStatusChanged(summary);
                }));
                return new ConsoleIpcResponse { Ok = true };
            }

            if (string.Equals(cmd, ConsoleIpcCommand.RefreshTab, StringComparison.OrdinalIgnoreCase))
            {
                int tab = msg.TabIndex;
                app.Dispatcher.BeginInvoke(new Action(delegate
                {
                    if (IsConsoleHostShuttingDown() || _mainWindow == null) return;
                    if (tab == 0 && _mainWindow.IsBlueprintDragging) return;
                    if (_engine != null) _engine.ReloadConfig();
                    if (!_mainWindow.IsVisible) return;
                    if (tab == 0) _mainWindow.RefreshZoneTabIfActive();
                    else if (tab == 4) _mainWindow.RefreshBeautyTabIfActive();
                    else if (tab == 7) _mainWindow.RefreshWallpaperTabIfActive();
                    else if (tab == 8) _mainWindow.RefreshTranslateTabIfActive();
                }));
                return new ConsoleIpcResponse { Ok = true };
            }

            return new ConsoleIpcResponse { Ok = false };
        }

        private static void ShutdownConsoleHostProcess(bool onlyIfIdle = false)
        {
            lock (_consoleLifecycleLock)
            {
                if (_consoleHostShuttingDown) return;
                if (!onlyIfIdle) _consoleForcedShutdownRequested = true;
                if (_consoleShutdownInProgress) return;
                _consoleShutdownInProgress = true;
            }

            var app = Application.Current;
            var dispatcher = app != null ? app.Dispatcher : null;
            Task pendingSaves = GetPendingConsoleSavesSnapshot();

            if (pendingSaves.IsCompleted)
            {
                if (dispatcher == null || dispatcher.HasShutdownStarted || dispatcher.HasShutdownFinished)
                {
                    CompleteConsoleHostShutdownFallback();
                }
                else if (dispatcher.CheckAccess())
                {
                    CompleteConsoleHostShutdownOnUiThread(onlyIfIdle);
                }
                else
                {
                    try
                    {
                        dispatcher.BeginInvoke(new Action(delegate { CompleteConsoleHostShutdownOnUiThread(onlyIfIdle); }));
                    }
                    catch (Exception diagEx)
                    {
                        DiagLog.Swallow("Program.ConsoleHost.ShutdownDispatchFast", diagEx);
                        CompleteConsoleHostShutdownFallback();
                    }
                }
                return;
            }

            Task.Run(async delegate
            {
                await WaitPendingConsoleSavesAsync(1500).ConfigureAwait(false);
                if (dispatcher != null && !dispatcher.HasShutdownStarted && !dispatcher.HasShutdownFinished)
                {
                    try
                    {
                        await dispatcher.InvokeAsync(delegate { CompleteConsoleHostShutdownOnUiThread(onlyIfIdle); });
                        return;
                    }
                    catch (Exception diagEx)
                    {
                        DiagLog.Swallow("Program.ConsoleHost.ShutdownDispatch", diagEx);
                    }
                }
                CompleteConsoleHostShutdownFallback();
            });
        }

        private static void CompleteConsoleHostShutdownOnUiThread(bool onlyIfIdle)
        {
            lock (_consoleLifecycleLock)
            {
                _consoleShutdownInProgress = false;
                if (_consoleHostShuttingDown) return;

                bool effectiveOnlyIfIdle = onlyIfIdle && !_consoleForcedShutdownRequested;
                if (effectiveOnlyIfIdle)
                {
                    if (_consolePendingOpenOps > 0
                        || (_mainWindow != null && (_mainWindow.IsVisible || !_mainWindow.CanRecycleIdleResources())))
                    {
                        return;
                    }
                }

                _consoleHostShuttingDown = true;
            }

            // CRITICAL ORDER to eliminate instant close/reopen races:
            // 1. Immediately close child IPC pipe so no new OpenTab/Activate can be accepted.
            DisposeConsoleIpcServer();
            // 2. Immediately release single-instance Mutex BEFORE WPF window teardown/CLR exit (50-150ms),
            //    so an instant reopen spawns Process B and acquires the Mutex immediately.
            ReleaseConsoleHostMutex();
            // 3. Close WPF window and shut down Application message loop.
            try
            {
                if (_mainWindow != null)
                {
                    _mainWindow.Close();
                    _mainWindow = null;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("Program.ShutdownConsoleHostProcess", diagEx); }

            if (Application.Current != null)
            {
                try { Application.Current.Shutdown(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.Shutdown", diagEx); }
            }
        }

        private static void CompleteConsoleHostShutdownFallback()
        {
            lock (_consoleLifecycleLock)
            {
                _consoleShutdownInProgress = false;
                if (_consoleHostShuttingDown) return;
                _consoleHostShuttingDown = true;
            }
            DisposeConsoleIpcServer();
            ReleaseConsoleHostMutex();
        }

        private static void ShutdownConsoleHostCleanup()
        {
            lock (_consoleLifecycleLock)
            {
                _consoleHostShuttingDown = true;
            }
            DisposeConsoleIpcServer();
            ReleaseConsoleHostMutex();
        }

        private static void DisposeConsoleIpcServer()
        {
            ConsoleHostIpcServer server;
            lock (_consoleLifecycleLock)
            {
                server = _ipcServer;
                _ipcServer = null;
            }
            if (server != null)
            {
                try { server.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.DisposeIpc", diagEx); }
            }
        }

        private static void ReleaseConsoleHostMutex()
        {
            Mutex mtx;
            lock (_consoleLifecycleLock)
            {
                mtx = _consoleHostMutex;
                _consoleHostMutex = null;
            }
            if (mtx != null)
            {
                try { mtx.ReleaseMutex(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.ReleaseMutex", diagEx); }
                try { mtx.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("Program.ConsoleHost.DisposeMutex", diagEx); }
            }
        }
    }
}
