using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;

namespace OtomachiClips.App.Shell;

/// <summary>
/// One app per user and engine pipe. A second launch asks the first to show its window and exits.
/// </summary>
internal sealed partial class SingleInstance : IDisposable
{
    private readonly Mutex _mutex;
    private readonly EventWaitHandle _show;
    private RegisteredWaitHandle? _wait;

    private SingleInstance(Mutex mutex, EventWaitHandle show)
    {
        _mutex = mutex;
        _show = show;
    }

    /// <summary>Null when another instance is already running.</summary>
    /// <param name="activateExisting">False for a background launch, which must not pop up a window.</param>
    public static SingleInstance? Acquire(string pipeName, bool activateExisting)
    {
        // An instance on another pipe (tests, a second engine) is independent.
        var id = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(pipeName.ToUpperInvariant())), 0, 8);
        var mutex = new Mutex(initiallyOwned: false, $@"Local\OtomachiClips-{id}", out var created);
        var show = new EventWaitHandle(false, EventResetMode.AutoReset, $@"Local\OtomachiClips-{id}-show");
        if (created)
        {
            return new SingleInstance(mutex, show);
        }

        if (activateExisting)
        {
            AllowSetForegroundWindow(-1); // lets the first instance take the foreground
            show.Set();
        }

        show.Dispose();
        mutex.Dispose();
        return null;
    }

    public void OnSecondLaunch(Action action) =>
        _wait = ThreadPool.RegisterWaitForSingleObject(_show, (_, _) => action(), null, Timeout.Infinite, executeOnlyOnce: false);

    public void Dispose()
    {
        _wait?.Unregister(null);
        _show.Dispose();
        _mutex.Dispose();
    }

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool AllowSetForegroundWindow(int processId);
}
