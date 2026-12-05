using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;
using Microsoft.Win32.SafeHandles;

namespace OtomachiClips.App.Shell;

/// <summary>Releases optional UI caches once per low-memory interval.</summary>
internal sealed partial class MemoryPressure : IDisposable
{
    private const int LowMemory = 0;
    private const int HighMemory = 1;

    private readonly Lock _gate = new();
    private readonly DispatcherQueue _dispatcher;
    private readonly Action _trim;
    private readonly Notification _low = new(CreateMemoryResourceNotification(LowMemory));
    private readonly Notification _high = new(CreateMemoryResourceNotification(HighMemory));
    private RegisteredWaitHandle? _wait;
    private bool _disposed;

    public MemoryPressure(DispatcherQueue dispatcher, Action trim)
    {
        _dispatcher = dispatcher;
        _trim = trim;
        if (!_low.SafeWaitHandle.IsInvalid && !_high.SafeWaitHandle.IsInvalid)
        {
            lock (_gate)
            {
                Arm(waitForLow: true);
            }
        }
    }

    private void Arm(bool waitForLow)
    {
        // Low and high are level-triggered. Wait for the opposite level to
        // rearm so a persistent notification cannot spin on a callback.
        _wait = ThreadPool.RegisterWaitForSingleObject(
            waitForLow ? _low : _high, (_, _) => OnLevel(waitForLow), null, Timeout.Infinite, executeOnlyOnce: true);
    }

    private void OnLevel(bool low)
    {
        lock (_gate)
        {
            if (_disposed)
            {
                return;
            }
            if (low)
            {
                _dispatcher.TryEnqueue(() =>
                {
                    lock (_gate)
                    {
                        if (!_disposed)
                        {
                            _trim();
                        }
                    }
                });
            }
            Arm(waitForLow: !low);
        }
    }

    public void Dispose()
    {
        lock (_gate)
        {
            _disposed = true;
            _wait?.Unregister(null);
            _wait = null;
            _low.Dispose();
            _high.Dispose();
        }
    }

    private sealed class Notification : WaitHandle
    {
        public Notification(SafeWaitHandle handle) => SafeWaitHandle = handle;
    }

    [LibraryImport("kernel32.dll", SetLastError = true)]
    private static partial SafeWaitHandle CreateMemoryResourceNotification(int type);
}
