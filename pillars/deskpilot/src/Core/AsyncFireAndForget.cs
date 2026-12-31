#nullable enable
using System;
using System.Threading.Tasks;

namespace DeskPilot
{
    /// <summary>
    /// Safe fire-and-forget helpers for UI/timer/callback entry points so background
    /// exceptions are routed to <see cref="DiagLog"/> instead of crashing the resident host via async void.
    /// </summary>
    internal static class AsyncFireAndForget
    {
        public static void SafeFireAndForget(this Task? task, string scope)
        {
            if (task == null) return;
            if (task.IsCompleted)
            {
                if (task.IsFaulted && task.Exception != null)
                {
                    DiagLog.Swallow(scope, task.Exception.GetBaseException());
                }
                return;
            }

            _ = ObserveAsync(task, scope);
        }

        public static void RunSafe(Func<Task>? action, string scope)
        {
            if (action == null) return;
            try
            {
                Task task = action();
                task.SafeFireAndForget(scope);
            }
            catch (OperationCanceledException)
            {
                // Expected cancellation.
            }
            catch (Exception ex)
            {
                DiagLog.Swallow(scope, ex);
            }
        }

        private static async Task ObserveAsync(Task task, string scope)
        {
            try
            {
                await task.ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                // Expected cancellation.
            }
            catch (Exception ex)
            {
                DiagLog.Swallow(scope, ex);
            }
        }
    }
}
