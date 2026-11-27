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
        StopEngine();
        var autostart = new Autostart(Environment.ProcessPath!);
        if (autostart.IsEnabled)
        {
            autostart.SetEnabled(false);
        }
    }
}
