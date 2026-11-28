using Microsoft.UI.Dispatching;
using OtomachiClips.Core;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.Services;

/// <summary>The app's long-lived objects and the actions used by both the pages and the tray.</summary>
public sealed class AppServices : IDisposable
{
    public AppServices(DispatcherQueue dispatcher)
    {
        Paths = AppPaths.FromEnvironment();
        Engine = new EngineClient(Paths.PipeName);
        Monitor = new EngineMonitor(Engine, dispatcher);
        Pictures = new SourcePictures(Engine);
        Clips = new ClipStore(Paths, Monitor);
        Notifier = new Notifier(Paths);
        Uploads = new Uploads(Paths, Clips, Notifier, dispatcher);
        Autostart = new Autostart(Environment.ProcessPath!);
        Updates = new Updates();

        Monitor.ClipSaved += () => _ = Clips.RefreshAsync();
        // The output folder may add clips the first listing could not reach.
        Monitor.ConfigChanged += () => _ = Clips.RefreshAsync();
        Monitor.NoticeRaised += notice =>
        {
            Notifier.SaveResult(notice);
            if (notice.Kind == Core.Notifications.NoticeKind.Ok && Monitor.Status?.LastClip is { } clip)
            {
                _ = Uploads.AutoUploadAsync(clip.Path);
            }
        };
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
        _ = Clips.RefreshAsync();
        _ = Updates.CheckAsync();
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
        await Monitor.PollAsync();
    }

    /// <summary>The engine's clip folder, or the default one while it is offline.</summary>
    public string ClipsFolder => Monitor.Config?.OutputPath is { Length: > 0 } path ? path : AppPaths.DefaultClipDir;

    public void Dispose()
    {
        Notifier.Close();
        Uploads.Dispose();
    }
}
