using System;
using System.Threading;
using System.Threading.Tasks;

namespace DeskPilot
{
    // Called on the dispatcher. Finish or supersede an in-flight command, prioritizing the latest intent.
    // Includes a hard safety timeout so Busy can NEVER stay locked true permanently if an engine call stalls.
    internal sealed class WallpaperManager
    {
        private readonly object _sync = new object();
        private readonly Func<WeWallpaperItem, Task<bool>> apply;
        private readonly int applyTimeoutMs;
        private WeWallpaperItem pending;
        private Action<WeWallpaperItem, bool> pendingCompleted;
        private CancellationTokenSource inFlightCts;

        public Action OnSupersede { get; set; }
        public bool Busy { get; private set; }

        public WallpaperManager(Func<WeWallpaperItem, Task<bool>> applyWallpaper, int timeoutMs = 9000)
        {
            apply = applyWallpaper;
            applyTimeoutMs = Math.Max(100, timeoutMs);
        }

        public async Task SelectAsync(WeWallpaperItem item, Action<WeWallpaperItem, bool> completed)
        {
            bool wasBusy;
            CancellationTokenSource ctsToCancel = null;
            Action supersedeHook = null;
            lock (_sync)
            {
                pending = item;
                pendingCompleted = completed;
                wasBusy = Busy;
                if (wasBusy)
                {
                    ctsToCancel = inFlightCts;
                    supersedeHook = OnSupersede;
                }
                else
                {
                    Busy = true;
                }
            }

            if (wasBusy)
            {
                if (ctsToCancel != null)
                {
                    try { ctsToCancel.Cancel(); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperManager.CancelSuperseded", diagEx); }
                }
                if (supersedeHook != null)
                {
                    try { supersedeHook(); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperManager.OnSupersede", diagEx); }
                }
                return;
            }

            try
            {
                while (true)
                {
                    WeWallpaperItem next;
                    Action<WeWallpaperItem, bool> nextCompleted;
                    CancellationTokenSource cts;
                    lock (_sync)
                    {
                        if (pending == null)
                        {
                            Busy = false;
                            return;
                        }
                        next = pending;
                        nextCompleted = pendingCompleted;
                        pending = null;
                        pendingCompleted = null;
                        cts = new CancellationTokenSource();
                        inFlightCts = cts;
                    }

                    bool success = false;
                    bool superseded = false;
                    try
                    {
                        var work = apply(next);
                        if (work != null)
                        {
                            var delayTask = Task.Delay(applyTimeoutMs, cts.Token);
                            var done = await Task.WhenAny(work, delayTask);
                            if (done == work)
                            {
                                success = await work;
                            }
                            else
                            {
                                success = false;
                            }
                        }
                    }
                    catch
                    {
                        success = false;
                    }
                    finally
                    {
                        lock (_sync)
                        {
                            if (ReferenceEquals(inFlightCts, cts))
                                inFlightCts = null;
                            superseded = pending != null || cts.IsCancellationRequested;
                        }
                        try { cts.Dispose(); } catch (Exception diagEx) { DiagLog.Swallow("WallpaperManager.DisposeCts", diagEx); }
                    }

                    if (!superseded && nextCompleted != null)
                    {
                        nextCompleted(next, success);
                    }
                }
            }
            finally
            {
                lock (_sync)
                {
                    Busy = false;
                    inFlightCts = null;
                }
            }
        }
    }
}
