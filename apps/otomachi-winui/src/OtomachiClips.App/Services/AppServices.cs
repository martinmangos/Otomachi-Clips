using Microsoft.UI.Dispatching;
using OtomachiClips.App.Shell;
using OtomachiClips.Core;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.Services;

/// <summary>The app's long-lived objects and the actions used by both the pages and the tray.</summary>
public sealed class AppServices : IDisposable
{
    private readonly MemoryPressure _memoryPressure;

    public AppServices(DispatcherQueue dispatcher)
    {
        Paths = AppPaths.FromEnvironment();
        Engine = new EngineClient(Paths.PipeName);
        Monitor = new EngineMonitor(Engine, dispatcher);
        Pictures = new SourcePictures(Engine);
        _memoryPressure = new MemoryPressure(dispatcher, Pictures.TrimCache);
        Clips = new ClipStore(Paths, Monitor);
        Notifier = new Notifier(Paths);
        Uploads = new Uploads(Paths, dispatcher);
        Autostart = new Autostart(Environment.ProcessPath!);
        Updates = new Updates();

        Monitor.ClipSaved += RefreshVisibleLibrary;
        // The output folder may add clips the first listing could not reach.
        Monitor.ConfigChanged += RefreshVisibleLibrary;
        Monitor.NoticeRaised += Notifier.SaveResult;
    }

    public AppPaths Paths { get; }

    public EngineClient Engine { get; }

    public EngineMonitor Monitor { get; }

    public SourcePictures Pictures { get; }

    public ClipStore Clips { get; }

    public Notifier Notifier { get; }

    public Uploads Uploads { get; }

    public Autostart Autostart { get; }

    public Updates Updates { get; }

    public void Start()
    {
        Log.Info($"pipe {Paths.PipeName}; biblioteca {Paths.DatabasePath}");
        _ = EngineLauncher.EnsureRunningAsync(Engine, AppContext.BaseDirectory);
        Monitor.Start();
        RefreshVisibleLibrary();
        _ = Updates.CheckAsync();
    }

    private void RefreshVisibleLibrary()
    {
        if (Monitor.WindowVisible)
        {
            _ = Clips.RefreshAsync();
        }
    }

    /// <summary>Saves the configured replay duration. The engine does the saving and counts it.</summary>
    public async Task<SavedReplay> SaveReplayAsync(string source)
    {
        var duration = Monitor.Status?.ReplayDurationSeconds is > 0 and var seconds ? seconds : 60;
        try
        {
            return await Engine.SaveReplayAsync(Format.DefaultClipName(DateTime.Now), duration, source);
        }
        finally
        {
            await Monitor.PollAsync();
        }
    }

    /// <summary>Starts the replay when idle and stops it when capturing.</summary>
    public async Task SetReplayAsync(bool enabled)
    {
        Monitor.Apply(enabled ? await Engine.StartReplayAsync() : await Engine.StopCaptureAsync());
        await Monitor.ReloadConfigAsync();
    }

    public async Task ShutdownEngineAsync()
    {
        await Engine.ShutdownAsync();
        await Task.Delay(300);
        Monitor.GoOffline();
    }

    /// <summary>The engine's clip folder, or the default one while it is offline.</summary>
    public string ClipsFolder => Monitor.Config?.OutputPath is { Length: > 0 } path ? path : AppPaths.DefaultClipDir;

    public void Dispose()
    {
        _memoryPressure.Dispose();
        Monitor.Dispose();
        Notifier.Close();
        Uploads.Dispose();
    }
}
