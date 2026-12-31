using System;
using System.Runtime.InteropServices;
using System.Windows.Interop;
using System.Windows.Threading;
using Microsoft.Win32;

namespace DeskPilot
{
    // One foreground notification source and one fallback clock for all visible desktop services.
    internal sealed class SystemStateMonitor : IDisposable
    {
        private delegate void WindowEvent(IntPtr hook, uint type, IntPtr hwnd, int obj, int child, uint thread, uint time);
        [DllImport("user32.dll")] private static extern IntPtr SetWinEventHook(uint first, uint last, IntPtr module,
            WindowEvent callback, uint process, uint thread, uint flags);
        [DllImport("user32.dll")] private static extern bool UnhookWinEvent(IntPtr hook);
        [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] private static extern IntPtr RegisterPowerSettingNotification(IntPtr hwnd, ref Guid key, int flags);
        [DllImport("user32.dll")] private static extern bool UnregisterPowerSettingNotification(IntPtr handle);

        private readonly HwndSource source;
        private readonly WindowEvent callback;
        private readonly IntPtr foreground, minimize, moves, desktopSwitch, switchEnd, display;
        private readonly DispatcherTimer timer = new DispatcherTimer(DispatcherPriority.Background);
        private readonly Action<bool, bool, bool> update;
        private readonly Action resumeOrUnlock;
        private readonly Action immediateForegroundSync;
        private bool disposed, locked, sleeping, off, eventDrivenPending;
        private int confirmSteps;
        private bool onBattery;
        private static Guid monitorState = new Guid("6FE69556-704A-47A0-8F24-C28D936FDA47");
        private const uint WINEVENT_SKIPOWNPROCESS = 0x0002;

        public SystemStateMonitor(HwndSource events, Action<bool, bool, bool> onUpdate, Action onResumeOrUnlock = null, Action onImmediateForegroundSync = null)
        {
            source = events;
            update = onUpdate;
            resumeOrUnlock = onResumeOrUnlock;
            immediateForegroundSync = onImmediateForegroundSync;
            callback = delegate(IntPtr hook, uint type, IntPtr hwnd, int obj, int child, uint thread, uint time)
            {
                if (immediateForegroundSync != null && (type == 3 || type == 0x17 || type == 0x15))
                {
                    try { immediateForegroundSync(); } catch (Exception diagEx) { DiagLog.Swallow("SystemStateMonitor.ImmediateForegroundSync", diagEx); }
                }
                Notify();
            };
            // NEVER hook global EVENT_OBJECT_LOCATIONCHANGE (0x800B) across all processes:
            // on Windows it fires on every 1000Hz mouse cursor move (OBJID_CURSOR), caret blink, and scroll,
            // flooding the UI message queue and causing mouse drift/stutter in other applications!
            foreground = SetWinEventHook(3, 3, IntPtr.Zero, callback, 0, 0, WINEVENT_SKIPOWNPROCESS);
            minimize = SetWinEventHook(0x16, 0x17, IntPtr.Zero, callback, 0, 0, WINEVENT_SKIPOWNPROCESS);
            moves = SetWinEventHook(11, 11, IntPtr.Zero, callback, 0, 0, WINEVENT_SKIPOWNPROCESS);
            switchEnd = SetWinEventHook(0x14, 0x15, IntPtr.Zero, callback, 0, 0, WINEVENT_SKIPOWNPROCESS);
            desktopSwitch = SetWinEventHook(0x20, 0x20, IntPtr.Zero, callback, 0, 0, WINEVENT_SKIPOWNPROCESS);
            display = RegisterPowerSettingNotification(events.Handle, ref monitorState, 0);
            events.AddHook(PowerMessage);
            SystemEvents.SessionSwitch += Session;
            SystemEvents.PowerModeChanged += Power;
            timer.Tick += Tick;
            ReadPower();
            Notify();
        }

        private IntPtr PowerMessage(IntPtr hwnd, int msg, IntPtr w, IntPtr l, ref bool handled)
        {
            if (msg == 0x218 && w.ToInt64() == 0x8013 && l != IntPtr.Zero &&
                (Guid)Marshal.PtrToStructure(l, typeof(Guid)) == monitorState && Marshal.ReadInt32(l, 16) >= 4)
            {
                bool prevOff = off;
                off = Marshal.ReadInt32(l, 20) == 0;
                Notify();
                if (prevOff && !off && resumeOrUnlock != null)
                {
                    try { resumeOrUnlock(); } catch (Exception diagEx) { DiagLog.Swallow("SystemStateMonitor.PowerMessage", diagEx); }
                }
            }
            return IntPtr.Zero;
        }

        private void Session(object sender, SessionSwitchEventArgs e)
        {
            source.Dispatcher.BeginInvoke(new Action(delegate
            {
                bool unlocked = false;
                switch (e.Reason)
                {
                    case SessionSwitchReason.SessionLock:
                    case SessionSwitchReason.ConsoleDisconnect:
                    case SessionSwitchReason.RemoteDisconnect: locked = true; break;
                    case SessionSwitchReason.SessionUnlock:
                    case SessionSwitchReason.ConsoleConnect:
                    case SessionSwitchReason.RemoteConnect: locked = false; unlocked = true; break;
                }
                Notify();
                if (unlocked && resumeOrUnlock != null)
                {
                    try { resumeOrUnlock(); } catch (Exception diagEx) { DiagLog.Swallow("SystemStateMonitor.Session", diagEx); }
                }
            }));
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct SYSTEM_POWER_STATUS
        {
            public byte ACLineStatus;
            public byte BatteryFlag;
            public byte BatteryLifePercent;
            public byte SystemStatusFlag;
            public uint BatteryLifeTime;
            public uint BatteryFullLifeTime;
        }

        [DllImport("kernel32.dll")]
        private static extern bool GetSystemPowerStatus(out SYSTEM_POWER_STATUS lpSystemPowerStatus);

        private void ReadPower()
        {
            SYSTEM_POWER_STATUS ps;
            onBattery = GetSystemPowerStatus(out ps) && ps.ACLineStatus == 0;
        }
        private void Power(object sender, PowerModeChangedEventArgs e)
        {
            source.Dispatcher.BeginInvoke(new Action(delegate
            {
                if (e.Mode == PowerModes.Suspend) sleeping = true;
                if (e.Mode == PowerModes.Resume) sleeping = off = false;
                ReadPower();
                Notify();
                if (e.Mode == PowerModes.Resume && resumeOrUnlock != null)
                {
                    try { resumeOrUnlock(); } catch (Exception diagEx) { DiagLog.Swallow("SystemStateMonitor.Power", diagEx); }
                }
            }));
        }
        public void Notify()
        {
            if (disposed) return;
            confirmSteps = 2;
            eventDrivenPending = true;
            if (timer.IsEnabled && timer.Interval.TotalMilliseconds <= 45) return;
            timer.Stop();
            timer.Interval = TimeSpan.FromMilliseconds(45);
            timer.Start();
        }
        internal static int ComputeFallbackIntervalMs(bool hasForegroundHook, DesktopActivityState govState)
        {
            if (!hasForegroundHook) return 600;
            return govState == DesktopActivityState.DeepStandby ? 3000 : 1200;
        }

        private void Tick(object sender, EventArgs e)
        {
            timer.Stop();
            if (disposed) return;
            bool unavailable = off || sleeping || locked;
            bool isEvent = eventDrivenPending;
            eventDrivenPending = false;
            update(unavailable, onBattery, isEvent);
            if (unavailable) return;
            int nextMs;
            if (confirmSteps >= 2)
            {
                confirmSteps = 1;
                nextMs = 200;
            }
            else if (confirmSteps == 1)
            {
                confirmSteps = 0;
                nextMs = 420;
            }
            else
            {
                nextMs = ComputeFallbackIntervalMs(foreground != IntPtr.Zero, DesktopResourceGovernor.CurrentState);
            }
            timer.Interval = TimeSpan.FromMilliseconds(nextMs);
            timer.Start();
        }

        public void Dispose()
        {
            disposed = true;
            timer.Stop();
            SystemEvents.SessionSwitch -= Session;
            SystemEvents.PowerModeChanged -= Power;
            source.RemoveHook(PowerMessage);
            if (display != IntPtr.Zero) UnregisterPowerSettingNotification(display);
            foreach (var hook in new[] { foreground, minimize, moves, switchEnd, desktopSwitch })
                if (hook != IntPtr.Zero) UnhookWinEvent(hook);
        }
    }
}
