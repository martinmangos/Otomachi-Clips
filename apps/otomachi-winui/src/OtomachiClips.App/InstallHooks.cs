using System.ComponentModel;
using System.Diagnostics;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Platform;

namespace OtomachiClips.App;

/// <summary>Work the installer runs without any window.</summary>
internal static class InstallHooks
{
    /// <summary>A running engine keeps its exe locked, so it must stop before files are replaced.</summary>
    public static void StopEngine()
    {
        try
        {
            new EngineClient(AppPaths.FromEnvironment().PipeName).ShutdownAsync().Wait(TimeSpan.FromSeconds(8));
        }
        catch (AggregateException)
        {
            // Not running.
        }

        // The engine answers first and exits right after.
        Thread.Sleep(1500);
    }

    public static void BeforeUninstall()
    {
        CloseRunningApp();
        StopEngine();
        var autostart = new Autostart(Environment.ProcessPath!);
        if (autostart.IsEnabled)
        {
            autostart.SetEnabled(false);
        }
    }

    /// <summary>
    /// The app waiting in the tray keeps its files locked, and the uninstaller does not always find
    /// it (seen with Velopack 1.2.161). Only processes started from this same exe are ended; this one
    /// is the hook itself. The app keeps no unsaved state.
    /// </summary>
    private static void CloseRunningApp()
    {
        var self = Environment.ProcessPath!;
        foreach (var process in Process.GetProcessesByName(Path.GetFileNameWithoutExtension(self)))
        {
            using (process)
            {
                try
                {
                    if (process.Id != Environment.ProcessId
                        && string.Equals(process.MainModule?.FileName, self, StringComparison.OrdinalIgnoreCase))
                    {
                        process.Kill();
                        process.WaitForExit(TimeSpan.FromSeconds(5));
                    }
                }
                catch (Exception e) when (e is Win32Exception or InvalidOperationException)
                {
                    // Already gone, or another user's process.
                }
            }
        }
    }
}
