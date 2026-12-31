using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;

namespace DeskPilot
{
    public sealed class SystemMediaSnapshot
    {
        public bool HasSession { get; set; }
        public bool IsPlaying { get; set; }
        public string Title { get; set; } = "";
        public string Artist { get; set; } = "";
        public string SourceApp { get; set; } = "";

        public bool SameContentAs(SystemMediaSnapshot other)
        {
            if (ReferenceEquals(this, other)) return true;
            if (other == null) return false;
            return HasSession == other.HasSession
                && IsPlaying == other.IsPlaying
                && string.Equals(Title ?? "", other.Title ?? "", StringComparison.Ordinal)
                && string.Equals(Artist ?? "", other.Artist ?? "", StringComparison.Ordinal)
                && string.Equals(SourceApp ?? "", other.SourceApp ?? "", StringComparison.Ordinal);
        }
    }

    /// <summary>
    /// Native C++20 WinRT COM SMTC event hub &amp; media-key controller via DeskPilot.NativeCore.dll.
    /// - Zero Microsoft.Windows.SDK.NET.dll / WinRT.Runtime.dll loading in the resident process.
    /// - Subscribes natively to CurrentSessionChanged / SessionsChanged / MediaPropertiesChanged / PlaybackInfoChanged.
    /// - Automatically detaches all native WinRT subscriptions &amp; watcher thread when the last UI subscriber unsubscribes.
    /// </summary>
    public static partial class SystemMediaService
    {
        private const byte VK_MEDIA_NEXT_TRACK = 0xB0;
        private const byte VK_MEDIA_PREV_TRACK = 0xB1;
        private const byte VK_MEDIA_PLAY_PAUSE = 0xB3;
        private const uint KEYEVENTF_KEYUP = 0x0002;

        private static readonly object _sync = new object();
        private static readonly NativeCoreInterop.SmtcChangedCallback _nativeChangedCallback = OnNativeSmtcChanged;
        private static Action<SystemMediaSnapshot> _mediaChanged;
        private static int _subscriberCount;
        private static bool _watcherRunning;
        private static bool _watcherStarting;
        private static bool _suspended;
        private static volatile SystemMediaSnapshot _latestSnapshot = new SystemMediaSnapshot();

        [LibraryImport("user32.dll")]
        private static partial void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);

        public static bool IsSmtcAvailable()
        {
            return OperatingSystem.IsWindowsVersionAtLeast(10, 0, 19041) && NativeCoreInterop.IsSmtcAvailable();
        }

        public static SystemMediaSnapshot LatestSnapshot
        {
            get { return _latestSnapshot; }
        }

        public static event Action<SystemMediaSnapshot> MediaChanged
        {
            add
            {
                if (value == null) return;
                bool startNow = false;
                lock (_sync)
                {
                    _mediaChanged += value;
                    _subscriberCount++;
                    if (_subscriberCount == 1) startNow = true;
                }
                if (startNow)
                {
                    StartWatcherAsync();
                }
                else
                {
                    var snap = _latestSnapshot;
                    ThreadPool.QueueUserWorkItem(delegate
                    {
                        try { value(snap); }
                        catch (Exception diagEx) { DiagLog.Swallow("SystemMediaService.ReplaySnapshot", diagEx); }
                    });
                }
            }
            remove
            {
                if (value == null) return;
                bool stopNow = false;
                lock (_sync)
                {
                    _mediaChanged -= value;
                    if (_subscriberCount > 0) _subscriberCount--;
                    if (_subscriberCount == 0) stopNow = true;
                }
                if (stopNow)
                {
                    StopWatcher();
                }
            }
        }

        public static Task<SystemMediaSnapshot> QueryCurrentAsync()
        {
            if (!IsSmtcAvailable()) return Task.FromResult(new SystemMediaSnapshot());
            return Task.Run(delegate
            {
                try
                {
                    SystemMediaSnapshot snap;
                    if (NativeCoreInterop.TryQuerySmtcSnapshot(out snap))
                    {
                        _latestSnapshot = snap;
                        return snap;
                    }
                }
                catch (Exception diagEx)
                {
                    DiagLog.Swallow("SystemMediaService.QueryCurrentAsync", diagEx);
                }
                return new SystemMediaSnapshot();
            });
        }

        public static void SendPlayPause()
        {
            if (!NativeCoreInterop.SendSmtcCommand(0))
                TapMediaKey(VK_MEDIA_PLAY_PAUSE);
            SchedulePostCommandRefreshes();
        }

        public static void SendNextTrack()
        {
            if (!NativeCoreInterop.SendSmtcCommand(1))
                TapMediaKey(VK_MEDIA_NEXT_TRACK);
            SchedulePostCommandRefreshes();
        }

        public static void SendPrevTrack()
        {
            if (!NativeCoreInterop.SendSmtcCommand(2))
                TapMediaKey(VK_MEDIA_PREV_TRACK);
            SchedulePostCommandRefreshes();
        }

        internal static SystemMediaSnapshot SelectBestSnapshot(IList<SystemMediaSnapshot> candidates)
        {
            if (candidates == null || candidates.Count == 0) return new SystemMediaSnapshot();

            // 1. Prefer an actively Playing session that has a real track title (avoids paused Chrome tabs hiding KuGou/Spotify!)
            for (int i = 0; i < candidates.Count; i++)
            {
                var c = candidates[i];
                if (c != null && c.HasSession && c.IsPlaying && !string.IsNullOrWhiteSpace(c.Title))
                    return c;
            }
            // 2. Otherwise prefer the first session (CurrentSession first) with a real track title
            for (int i = 0; i < candidates.Count; i++)
            {
                var c = candidates[i];
                if (c != null && c.HasSession && !string.IsNullOrWhiteSpace(c.Title))
                    return c;
            }
            // 3. Otherwise return the first valid session
            for (int i = 0; i < candidates.Count; i++)
            {
                var c = candidates[i];
                if (c != null && c.HasSession)
                    return c;
            }
            return new SystemMediaSnapshot();
        }

        public static void SetSuspended(bool suspended)
        {
            lock (_sync)
            {
                if (_suspended == suspended) return;
                _suspended = suspended;
            }
            NativeCoreInterop.SetSmtcSuspended(suspended);
        }

        private static void StartWatcherAsync()
        {
            if (!IsSmtcAvailable()) return;
            bool suspendedCopy;
            lock (_sync)
            {
                if (_watcherStarting || _watcherRunning) return;
                _watcherStarting = true;
                suspendedCopy = _suspended;
            }

            Task.Run(delegate
            {
                try
                {
                    NativeCoreInterop.SetSmtcSuspended(suspendedCopy);
                    bool started = NativeCoreInterop.TryStartSmtcWatcher(_nativeChangedCallback);
                    bool keepRunning;
                    lock (_sync)
                    {
                        _watcherStarting = false;
                        keepRunning = started && _subscriberCount > 0;
                        _watcherRunning = keepRunning;
                    }
                    if (started && !keepRunning)
                    {
                        NativeCoreInterop.StopSmtcWatcher();
                    }
                    else if (keepRunning)
                    {
                        BroadcastCurrentFromNative(true);
                    }
                }
                catch (Exception diagEx)
                {
                    lock (_sync) { _watcherStarting = false; }
                    DiagLog.Swallow("SystemMediaService.StartWatcherAsync", diagEx);
                }
            });
        }

        private static void StopWatcher()
        {
            lock (_sync)
            {
                _watcherRunning = false;
            }
            Task.Run(delegate
            {
                try
                {
                    bool shouldStop;
                    lock (_sync) { shouldStop = _subscriberCount == 0 && !_watcherRunning; }
                    if (shouldStop) NativeCoreInterop.StopSmtcWatcher();
                }
                catch (Exception diagEx) { DiagLog.Swallow("SystemMediaService.StopWatcher", diagEx); }
            });
        }

        private static void OnNativeSmtcChanged()
        {
            BroadcastCurrentFromNative(false);
        }

        private static void BroadcastCurrentFromNative(bool forceBroadcast)
        {
            SystemMediaSnapshot snap;
            if (!NativeCoreInterop.TryQuerySmtcSnapshot(out snap))
                return;

            Action<SystemMediaSnapshot> handlers;
            lock (_sync)
            {
                if (_subscriberCount <= 0) return;
                handlers = _mediaChanged;
            }
            if (handlers == null) return;

            var prev = _latestSnapshot;
            _latestSnapshot = snap;
            if (forceBroadcast || !snap.SameContentAs(prev))
            {
                ThreadPool.QueueUserWorkItem(delegate
                {
                    try { handlers(snap); }
                    catch (Exception diagEx) { DiagLog.Swallow("SystemMediaService.Broadcast", diagEx); }
                });
            }
        }

        private static void SchedulePostCommandRefreshes()
        {
            bool hasSubs;
            lock (_sync) { hasSubs = _subscriberCount > 0; }
            if (!hasSubs) return;
            Task.Run(async delegate
            {
                try
                {
                    await Task.Delay(160).ConfigureAwait(false);
                    BroadcastCurrentFromNative(false);
                    await Task.Delay(340).ConfigureAwait(false);
                    BroadcastCurrentFromNative(false);
                }
                catch (Exception diagEx) { DiagLog.Swallow("SystemMediaService.SchedulePostCommandRefreshes", diagEx); }
            });
        }

        private static void TapMediaKey(byte vk)
        {
            try
            {
                keybd_event(vk, 0, 0, UIntPtr.Zero);
                keybd_event(vk, 0, KEYEVENTF_KEYUP, UIntPtr.Zero);
            }
            catch (Exception diagEx) { DiagLog.Swallow("SystemMediaService.TapMediaKey", diagEx); }
        }
    }
}
