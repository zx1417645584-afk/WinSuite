using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Net.NetworkInformation;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Threading;

namespace DeskPilot
{
    public sealed class TelemetrySnapshot
    {
        public int CpuPercent;
        public int GpuPercent;
        public int MemPercent;
        public double UpKbps;
        public double DownKbps;
    }

    /// <summary>
    /// Shared singleton 1s clock bus + 1.5s system telemetry bus across desktop widgets &amp; Dynamic Island:
    /// - Consolidates duplicate 1s clock DispatcherTimers into one shared timer (0% CPU when 0 active subscribers).
    /// - Consolidates LivePerfMonitor.Sample() across all performance widgets into one shared background sample,
    ///   and releases PDH PerformanceCounterCategory resources immediately when subscriber count drops to 0.
    /// </summary>
    public static class DesktopTelemetryAndClockBus
    {
        private sealed class ClockSubscriber
        {
            public object Owner;
            public Action<DateTime> Callback;
            public Dispatcher Dispatcher;
            public bool Active;
        }

        private sealed class PerfSubscriber
        {
            public object Owner;
            public Action<TelemetrySnapshot> Callback;
            public Dispatcher Dispatcher;
            public bool Active;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct FILETIME { public uint Low; public uint High; }

        [StructLayout(LayoutKind.Sequential)]
        private struct MEMORYSTATUSEX
        {
            public uint dwLength;
            public uint dwMemoryLoad;
            public ulong ullTotalPhys;
            public ulong ullAvailPhys;
            public ulong ullTotalPageFile;
            public ulong ullAvailPageFile;
            public ulong ullTotalVirtual;
            public ulong ullAvailVirtual;
            public ulong ullAvailExtendedVirtual;
        }

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool GetSystemTimes(out FILETIME idle, out FILETIME kernel, out FILETIME user);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool GlobalMemoryStatusEx(ref MEMORYSTATUSEX lpBuffer);

        private static readonly object _busSync = new object();
        private static readonly List<ClockSubscriber> _clockSubs = new List<ClockSubscriber>();
        private static readonly List<PerfSubscriber> _perfSubs = new List<PerfSubscriber>();
        private static Dispatcher _uiDispatcher;
        private static DispatcherTimer _clockTimer;
        private static DispatcherTimer _perfTimer;
        private static bool _samplingInFlight;
        private static bool _perfPausedByExternalFg;

        private static readonly object _sampleSync = new object();
        private static ulong _prevIdle;
        private static ulong _prevKernel;
        private static ulong _prevUser;
        private static bool _hasPrevCpu;
        private static long _prevNetSent;
        private static long _prevNetRecv;
        private static long _prevNetTicks;
        private static bool _hasPrevNet;
        private static int _lastCpu;
        private static int _lastMem;
        private static int _lastGpu;
        private static double _lastUpKbps;
        private static double _lastDownKbps;
        private static long _lastSampleTick;
        private static PerformanceCounterCategory _gpuCategory;
        private static InstanceDataCollection _prevGpuUtil;
        private static bool _gpuUnavailable;

        public static int ActiveClockSubscriberCount
        {
            get
            {
                lock (_busSync)
                {
                    int n = 0;
                    for (int i = 0; i < _clockSubs.Count; i++) if (_clockSubs[i].Active) n++;
                    return n;
                }
            }
        }

        public static int TotalPerfSubscriberCount
        {
            get { lock (_busSync) { return _perfSubs.Count; } }
        }

        public static int ActivePerfSubscriberCount
        {
            get
            {
                lock (_busSync)
                {
                    int n = 0;
                    for (int i = 0; i < _perfSubs.Count; i++) if (_perfSubs[i].Active) n++;
                    return n;
                }
            }
        }

        internal static bool IsClockTimerEnabledForTest
        {
            get { lock (_busSync) { return _clockTimer != null && _clockTimer.IsEnabled; } }
        }

        internal static bool IsPerfTimerEnabledForTest
        {
            get { lock (_busSync) { return _perfTimer != null && _perfTimer.IsEnabled; } }
        }

        internal static bool HasAllocatedPdhResources
        {
            get { lock (_sampleSync) { return _gpuCategory != null || _prevGpuUtil != null; } }
        }

        public static void SubscribeClock(object owner, Dispatcher dispatcher, Action<DateTime> callback, bool active = true)
        {
            if (owner == null || callback == null) return;
            lock (_busSync)
            {
                if (_uiDispatcher == null) _uiDispatcher = dispatcher ?? (Application.Current != null ? Application.Current.Dispatcher : null);
                ClockSubscriber existing = FindClockSubLocked(owner);
                if (existing != null)
                {
                    existing.Callback = callback;
                    existing.Dispatcher = dispatcher ?? existing.Dispatcher;
                    existing.Active = active;
                }
                else
                {
                    _clockSubs.Add(new ClockSubscriber
                    {
                        Owner = owner,
                        Callback = callback,
                        Dispatcher = dispatcher ?? _uiDispatcher,
                        Active = active
                    });
                }
            }
            SyncClockTimer();
        }

        public static void SetClockActive(object owner, bool active)
        {
            if (owner == null) return;
            lock (_busSync)
            {
                ClockSubscriber sub = FindClockSubLocked(owner);
                if (sub != null) sub.Active = active;
            }
            SyncClockTimer();
        }

        public static void UnsubscribeClock(object owner)
        {
            if (owner == null) return;
            lock (_busSync)
            {
                for (int i = _clockSubs.Count - 1; i >= 0; i--)
                {
                    if (ReferenceEquals(_clockSubs[i].Owner, owner))
                        _clockSubs.RemoveAt(i);
                }
            }
            SyncClockTimer();
        }

        public static void SubscribePerf(object owner, Dispatcher dispatcher, Action<TelemetrySnapshot> callback, bool active = true)
        {
            if (owner == null || callback == null) return;
            lock (_busSync)
            {
                if (_uiDispatcher == null) _uiDispatcher = dispatcher ?? (Application.Current != null ? Application.Current.Dispatcher : null);
                PerfSubscriber existing = FindPerfSubLocked(owner);
                if (existing != null)
                {
                    existing.Callback = callback;
                    existing.Dispatcher = dispatcher ?? existing.Dispatcher;
                    existing.Active = active;
                }
                else
                {
                    _perfSubs.Add(new PerfSubscriber
                    {
                        Owner = owner,
                        Callback = callback,
                        Dispatcher = dispatcher ?? _uiDispatcher,
                        Active = active
                    });
                }
            }
            SyncPerfTimer();
            if (active && !DesktopResourceGovernor.IsExternalForegroundAppActive())
            {
                TriggerPerfSampleAsync();
            }
        }

        public static void SetPerfActive(object owner, bool active)
        {
            if (owner == null) return;
            bool becameActive = false;
            lock (_busSync)
            {
                PerfSubscriber sub = FindPerfSubLocked(owner);
                if (sub != null)
                {
                    becameActive = !sub.Active && active;
                    sub.Active = active;
                }
            }
            SyncPerfTimer();
            if (becameActive && !DesktopResourceGovernor.IsExternalForegroundAppActive())
            {
                TriggerPerfSampleAsync();
            }
        }

        public static void UnsubscribePerf(object owner)
        {
            if (owner == null) return;
            bool zeroSubs;
            lock (_busSync)
            {
                for (int i = _perfSubs.Count - 1; i >= 0; i--)
                {
                    if (ReferenceEquals(_perfSubs[i].Owner, owner))
                        _perfSubs.RemoveAt(i);
                }
                zeroSubs = _perfSubs.Count == 0;
            }
            SyncPerfTimer();
            if (zeroSubs)
            {
                ReleasePdhResources();
            }
        }

        public static void ReleasePdhResources()
        {
            lock (_sampleSync)
            {
                _gpuCategory = null;
                _prevGpuUtil = null;
                _gpuUnavailable = false;
                _lastSampleTick = 0;
            }
            try { PerformanceCounter.CloseSharedResources(); }
            catch (Exception diagEx) { DiagLog.Swallow("DesktopTelemetryAndClockBus.ReleasePdhResources", diagEx); }
        }

        private static ClockSubscriber FindClockSubLocked(object owner)
        {
            for (int i = 0; i < _clockSubs.Count; i++)
                if (ReferenceEquals(_clockSubs[i].Owner, owner)) return _clockSubs[i];
            return null;
        }

        private static PerfSubscriber FindPerfSubLocked(object owner)
        {
            for (int i = 0; i < _perfSubs.Count; i++)
                if (ReferenceEquals(_perfSubs[i].Owner, owner)) return _perfSubs[i];
            return null;
        }

        private static void SyncClockTimer()
        {
            Dispatcher disp;
            lock (_busSync)
            {
                disp = _uiDispatcher ?? (Application.Current != null ? Application.Current.Dispatcher : null);
            }
            if (disp == null) return;
            Action apply = delegate
            {
                lock (_busSync)
                {
                    bool activeNow = false;
                    for (int i = 0; i < _clockSubs.Count; i++)
                        if (_clockSubs[i].Active) { activeNow = true; break; }

                    if (activeNow)
                    {
                        if (_clockTimer == null)
                        {
                            _clockTimer = new DispatcherTimer(DispatcherPriority.Background, disp) { Interval = TimeSpan.FromSeconds(1) };
                            _clockTimer.Tick += OnClockTimerTick;
                        }
                        if (!_clockTimer.IsEnabled) _clockTimer.Start();
                    }
                    else if (_clockTimer != null && _clockTimer.IsEnabled)
                    {
                        _clockTimer.Stop();
                    }
                }
            };
            if (disp.CheckAccess()) apply();
            else disp.BeginInvoke(apply);
        }

        private static void SyncPerfTimer()
        {
            Dispatcher disp;
            lock (_busSync)
            {
                disp = _uiDispatcher ?? (Application.Current != null ? Application.Current.Dispatcher : null);
            }
            if (disp == null) return;
            Action apply = delegate
            {
                lock (_busSync)
                {
                    bool activeNow = false;
                    for (int i = 0; i < _perfSubs.Count; i++)
                        if (_perfSubs[i].Active) { activeNow = true; break; }

                    if (activeNow)
                    {
                        if (_perfTimer == null)
                        {
                            _perfTimer = new DispatcherTimer(DispatcherPriority.Background, disp) { Interval = TimeSpan.FromMilliseconds(1500) };
                            _perfTimer.Tick += OnPerfTimerTick;
                        }
                        if (!_perfTimer.IsEnabled) _perfTimer.Start();
                    }
                    else if (_perfTimer != null && _perfTimer.IsEnabled)
                    {
                        _perfTimer.Stop();
                    }
                }
            };
            if (disp.CheckAccess()) apply();
            else disp.BeginInvoke(apply);
        }

        private static void OnClockTimerTick(object sender, EventArgs e)
        {
            List<ClockSubscriber> targets = null;
            int desiredClockMs = DesktopResourceGovernor.CurrentState == DesktopActivityState.DeepStandby ? 5000 : 1000;
            lock (_busSync)
            {
                if (_clockTimer != null && (int)_clockTimer.Interval.TotalMilliseconds != desiredClockMs)
                {
                    _clockTimer.Interval = TimeSpan.FromMilliseconds(desiredClockMs);
                }
                for (int i = 0; i < _clockSubs.Count; i++)
                {
                    if (_clockSubs[i].Active)
                    {
                        if (targets == null) targets = new List<ClockSubscriber>(_clockSubs.Count);
                        targets.Add(_clockSubs[i]);
                    }
                }
            }
            if (targets == null)
            {
                SyncClockTimer();
                return;
            }
            DateTime now = DateTime.Now;
            for (int i = 0; i < targets.Count; i++)
            {
                var sub = targets[i];
                try
                {
                    if (sub.Dispatcher == null || sub.Dispatcher.CheckAccess()) sub.Callback(now);
                    else sub.Dispatcher.BeginInvoke(DispatcherPriority.Background, sub.Callback, now);
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopTelemetryAndClockBus.OnClockTimerTick", diagEx); }
            }
        }

        private static void OnPerfTimerTick(object sender, EventArgs e)
        {
            if (ActivePerfSubscriberCount == 0)
            {
                SyncPerfTimer();
                return;
            }
            if (DesktopResourceGovernor.IsExternalForegroundAppActive())
            {
                if (!_perfPausedByExternalFg)
                {
                    _perfPausedByExternalFg = true;
                    lock (_busSync)
                    {
                        if (_perfTimer != null && _perfTimer.Interval.TotalMilliseconds < 4000)
                            _perfTimer.Interval = TimeSpan.FromMilliseconds(4500);
                    }
                }
                return;
            }
            if (_perfPausedByExternalFg)
            {
                _perfPausedByExternalFg = false;
                lock (_busSync)
                {
                    if (_perfTimer != null) _perfTimer.Interval = TimeSpan.FromMilliseconds(1500);
                }
            }
            TriggerPerfSampleAsync();
        }

        private static void TriggerPerfSampleAsync()
        {
            TriggerPerfSampleInternalAsync().SafeFireAndForget("DesktopTelemetryAndClockBus.TriggerPerfSampleAsync");
        }

        private static async Task TriggerPerfSampleInternalAsync()
        {
            if (_samplingInFlight || DesktopResourceGovernor.IsExternalForegroundAppActive()) return;
            if (ActivePerfSubscriberCount == 0) return;

            _samplingInFlight = true;
            try
            {
                TelemetrySnapshot snap = await Task.Run(SampleNow).ConfigureAwait(false);
                if (snap == null) return;
                List<PerfSubscriber> targets = null;
                lock (_busSync)
                {
                    for (int i = 0; i < _perfSubs.Count; i++)
                    {
                        if (_perfSubs[i].Active)
                        {
                            if (targets == null) targets = new List<PerfSubscriber>(_perfSubs.Count);
                            targets.Add(_perfSubs[i]);
                        }
                    }
                }
                if (targets == null) return;
                for (int i = 0; i < targets.Count; i++)
                {
                    var sub = targets[i];
                    try
                    {
                        if (sub.Dispatcher == null || sub.Dispatcher.CheckAccess()) sub.Callback(snap);
                        else { var op = sub.Dispatcher.BeginInvoke(DispatcherPriority.Background, sub.Callback, snap); }
                    }
                    catch (Exception diagEx) { DiagLog.Swallow("DesktopTelemetryAndClockBus.TriggerPerfSampleAsync", diagEx); }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("DesktopTelemetryAndClockBus.TriggerPerfSampleAsync", diagEx); }
            finally
            {
                _samplingInFlight = false;
            }
        }

        private static ulong ToUInt64(FILETIME ft) { return ((ulong)ft.High << 32) | ft.Low; }

        public static TelemetrySnapshot SampleNow()
        {
            lock (_sampleSync)
            {
                long now = Environment.TickCount & 0x7FFFFFFF;
                if (_lastSampleTick != 0 && (now - _lastSampleTick) < 900 && (now - _lastSampleTick) >= 0)
                {
                    return new TelemetrySnapshot { CpuPercent = _lastCpu, GpuPercent = _lastGpu, MemPercent = _lastMem, UpKbps = _lastUpKbps, DownKbps = _lastDownKbps };
                }
                _lastSampleTick = now;

                try
                {
                    FILETIME fi, fk, fu;
                    if (GetSystemTimes(out fi, out fk, out fu))
                    {
                        ulong id = ToUInt64(fi), ke = ToUInt64(fk), us = ToUInt64(fu);
                        if (_hasPrevCpu)
                        {
                            ulong dIdle = id - _prevIdle;
                            ulong dTotal = (ke - _prevKernel) + (us - _prevUser);
                            if (dTotal > 0)
                                _lastCpu = Math.Max(0, Math.Min(100, (int)Math.Round(100.0 * (dTotal - dIdle) / dTotal)));
                        }
                        _prevIdle = id; _prevKernel = ke; _prevUser = us; _hasPrevCpu = true;
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopTelemetryAndClockBus.Cpu", diagEx); }

                try
                {
                    var ms = new MEMORYSTATUSEX { dwLength = (uint)Marshal.SizeOf(typeof(MEMORYSTATUSEX)) };
                    if (GlobalMemoryStatusEx(ref ms))
                        _lastMem = (int)Math.Max(0, Math.Min(100, ms.dwMemoryLoad));
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopTelemetryAndClockBus.Mem", diagEx); }

                try
                {
                    long sent = 0, recv = 0;
                    foreach (var nic in NetworkInterface.GetAllNetworkInterfaces())
                    {
                        if (nic.OperationalStatus != OperationalStatus.Up) continue;
                        if (nic.NetworkInterfaceType == NetworkInterfaceType.Loopback || nic.NetworkInterfaceType == NetworkInterfaceType.Tunnel) continue;
                        var st = nic.GetIPv4Statistics();
                        sent += st.BytesSent;
                        recv += st.BytesReceived;
                    }
                    long ticks = Stopwatch.GetTimestamp();
                    if (_hasPrevNet)
                    {
                        double sec = (ticks - _prevNetTicks) / (double)Stopwatch.Frequency;
                        if (sec > 0.1)
                        {
                            _lastUpKbps = Math.Max(0, (sent - _prevNetSent) / 1024.0 / sec);
                            _lastDownKbps = Math.Max(0, (recv - _prevNetRecv) / 1024.0 / sec);
                        }
                    }
                    _prevNetSent = sent; _prevNetRecv = recv; _prevNetTicks = ticks; _hasPrevNet = true;
                }
                catch (Exception diagEx) { DiagLog.Swallow("DesktopTelemetryAndClockBus.Net", diagEx); }

                if (!_gpuUnavailable)
                {
                    try
                    {
                        if (_gpuCategory == null)
                            _gpuCategory = new PerformanceCounterCategory("GPU Engine");
                        var data = _gpuCategory.ReadCategory();
                        var utilCol = data != null ? data["Utilization Percentage"] : null;
                        if (utilCol != null)
                        {
                            if (_prevGpuUtil == null)
                            {
                                _prevGpuUtil = utilCol;
                                Thread.Sleep(120);
                                data = _gpuCategory.ReadCategory();
                                utilCol = data != null ? data["Utilization Percentage"] : null;
                            }
                            if (utilCol != null && _prevGpuUtil != null)
                            {
                                float sum3d = 0f, sumVideo = 0f, sumCopy = 0f, sumCompute = 0f;
                                foreach (System.Collections.DictionaryEntry entry in utilCol)
                                {
                                    string instName = entry.Key as string;
                                    if (string.IsNullOrEmpty(instName) || !_prevGpuUtil.Contains(instName)) continue;
                                    var prevData = _prevGpuUtil[instName];
                                    var currData = entry.Value as InstanceData;
                                    if (prevData == null || currData == null) continue;
                                    float val = CounterSample.Calculate(prevData.Sample, currData.Sample);
                                    if (val <= 0f || float.IsNaN(val) || float.IsInfinity(val)) continue;
                                    if (instName.IndexOf("engtype_3D", StringComparison.OrdinalIgnoreCase) >= 0) sum3d += val;
                                    else if (instName.IndexOf("engtype_VideoDecode", StringComparison.OrdinalIgnoreCase) >= 0) sumVideo += val;
                                    else if (instName.IndexOf("engtype_Copy", StringComparison.OrdinalIgnoreCase) >= 0) sumCopy += val;
                                    else if (instName.IndexOf("engtype_Compute", StringComparison.OrdinalIgnoreCase) >= 0 ||
                                             instName.IndexOf("engtype_Cuda", StringComparison.OrdinalIgnoreCase) >= 0) sumCompute += val;
                                }
                                float maxEng = Math.Max(Math.Max(sum3d, sumVideo), Math.Max(sumCopy, sumCompute));
                                _lastGpu = Math.Max(0, Math.Min(100, (int)Math.Round(maxEng)));
                            }
                            _prevGpuUtil = utilCol;
                        }
                    }
                    catch
                    {
                        _gpuUnavailable = true;
                        _prevGpuUtil = null;
                    }
                }

                return new TelemetrySnapshot { CpuPercent = _lastCpu, GpuPercent = _lastGpu, MemPercent = _lastMem, UpKbps = _lastUpKbps, DownKbps = _lastDownKbps };
            }
        }
    }
}
