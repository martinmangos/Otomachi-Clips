using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using OtomachiClips.App.Shell;
using OtomachiClips.Core;
using OtomachiClips.Core.Platform;
using Velopack;

namespace OtomachiClips.App;

public static class Program
{
    [STAThread]
    private static void Main(string[] args)
    {
        // Must run first: handles the installer's install/update/uninstall hooks and may exit.
        VelopackApp.Build().OnBeforeUninstallFastCallback(_ => InstallHooks.BeforeUninstall()).OnBeforeUpdateFastCallback(_ => InstallHooks.StopEngine()).Run();

        var background = args.Contains(Autostart.BackgroundArgument, StringComparer.OrdinalIgnoreCase);
        var paths = AppPaths.FromEnvironment();
        var instance = SingleInstance.Acquire(paths.PipeName, activateExisting: !background);
        if (instance is null)
        {
            return;
        }

        AppPaths.MigrateLegacyDirs();
        Log.Start(paths.LogDirectory);

        WinRT.ComWrappersSupport.InitializeComWrappers();
        Application.Start(_ =>
        {
            var context = new DispatcherQueueSynchronizationContext(DispatcherQueue.GetForCurrentThread());
            SynchronizationContext.SetSynchronizationContext(context);
            new App(instance, background);
        });
    }
}
