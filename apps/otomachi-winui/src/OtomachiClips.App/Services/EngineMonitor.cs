using System.Diagnostics;
using Microsoft.UI.Dispatching;
using OtomachiClips.Core;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Notifications;

namespace OtomachiClips.App.Services;

/// <summary>
/// The only poller of the engine. The window, the tray and the notices all read from here. Lives on
/// the UI thread, so its events can touch controls directly.
/// </summary>
public sealed class EngineMonitor : IDisposable
{
    private static readonly TimeSpan Interval = TimeSpan.FromMilliseconds(500);

    private readonly EngineClient _client;
    private readonly DispatcherQueueTimer _timer;
    private readonly SaveTracker _tracker = new();
    private readonly HandoverGrace _grace = new();
    private bool _polling;
    private int _ticks;
    private ulong? _clipsSaved;
    private bool _windowVisible;
    private long _lastResourceSample = Stopwatch.GetTimestamp();

    public EngineMonitor(EngineClient client, DispatcherQueue dispatcher)
    {
        _client = client;
        _timer = dispatcher.CreateTimer();
        _timer.Interval = Interval;
        _timer.Tick += async (_, _) => await PollAsync();
    }

    /// <summary>Null while the engine is offline.</summary>
    public EngineStatus? Status { get; private set; }

    public EngineConfig? Config { get; private set; }

    public ActiveSource? ActiveSource { get; private set; }

    public CaptureSource[] Sources { get; private set; } = [];

    public EncoderEntry[] Encoders { get; private set; } = [];

    public AudioDevice[] Devices { get; private set; } = [];

    public bool Online => Status is not null;

    /// <summary>Set by the window: while hidden, only the status needed by tray and notices is fetched.</summary>
    public bool WindowVisible
    {
        get => _windowVisible;
        set
        {
            if (_windowVisible != value)
            {
                _windowVisible = value;
                VisibilityChanged?.Invoke();
            }
        }
    }

    public event Action? VisibilityChanged;

    /// <summary>Status, connection or the active source changed.</summary>
    public event Action? Changed;

    /// <summary>Config, sources, encoders or devices were reloaded.</summary>
    public event Action? ConfigChanged;

    /// <summary>The engine saved a clip from any origin (button, tray or hotkey).</summary>
    public event Action? ClipSaved;

    public event Action<Notice>? NoticeRaised;

    public void Start()
    {
        _timer.Start();
        _ = PollAsync();
    }

    public void Dispose() => _timer.Stop();

    public async Task PollAsync()
    {
        if (_polling)
        {
            return;
        }

        _polling = true;
        try
        {
            SampleResources();
            EngineStatus status;
            try
            {
                status = await _client.GetStatusAsync();
            }
            catch (EngineException)
            {
                if (_grace.Gone(Status))
                {
                    GoOffline();
                }

                return;
            }

            _grace.Answered();
            var reload = !Online || HandoverGrace.Moved(Status, status);
            Apply(status);

            if (reload)
            {
                await ReloadCatalogAsync();
            }
            else if (WindowVisible && _ticks++ % 3 == 0)
            {
                await RefreshActiveSourceAsync();
                await RefreshMeasuredEncodersAsync();
            }
        }
        catch (Exception e)
        {
            // A UI handler failed: log it and keep polling.
            Log.Error("error al procesar el estado del motor", e);
        }
        finally
        {
            _polling = false;
        }
    }

    private void SampleResources()
    {
        if (Stopwatch.GetElapsedTime(_lastResourceSample) < TimeSpan.FromSeconds(30))
        {
            return;
        }

        _lastResourceSample = Stopwatch.GetTimestamp();
        using var process = Process.GetCurrentProcess();
        Log.Info($"desktop resources pid={process.Id} visible={WindowVisible} private_bytes={process.PrivateMemorySize64} working_set={process.WorkingSet64} handles={process.HandleCount} managed_bytes={GC.GetTotalMemory(false)} gen2_collections={GC.CollectionCount(2)}");
    }

    /// <summary>Takes the status a command returned, without waiting for the next poll.</summary>
    public void Apply(EngineStatus status)
    {
        // Whole percentages: the fill level alone must not redraw the UI on every poll.
        status = status with { BufferUsagePercent = Math.Round(status.BufferUsagePercent) };
        var changed = status != Status;
        Status = status;
        if (_tracker.Observe(status) is { } notice)
        {
            NoticeRaised?.Invoke(notice);
        }

        if (_clipsSaved is { } previous && status.ClipsSaved > previous)
        {
            ClipSaved?.Invoke();
        }

        _clipsSaved = status.ClipsSaved;
        if (changed && WindowVisible)
        {
            Changed?.Invoke();
        }
    }

    /// <summary>Redraws after the window comes back: changes were not published while hidden.</summary>
    public void Refresh() => Changed?.Invoke();

    public async Task ReloadConfigAsync()
    {
        try
        {
            if (Encoders.Length == 0)
            {
                Encoders = await _client.GetEncodersAsync();
            }

            Config = await _client.GetConfigAsync();
            ConfigChanged?.Invoke();
            Changed?.Invoke();
        }
        catch (EngineException e)
        {
            Log.Warn($"no se pudo leer la configuración: {e.Message}");
        }
    }

    /// <summary>Everything that rarely changes: sources, encoders, audio devices and config.</summary>
    public async Task ReloadCatalogAsync()
    {
        // A restarted engine may know more (or less) about this PC's encoders.
        Encoders = [];
        try
        {
            Sources = await _client.GetSourcesAsync();
            Devices = await _client.GetAudioDevicesAsync();
        }
        catch (EngineException e)
        {
            Log.Warn($"no se pudo leer fuentes o dispositivos: {e.Message}");
        }

        await ReloadConfigAsync();
        await RefreshActiveSourceAsync();
    }

    /// <summary>While the engine is still measuring this PC, asks again until it has finished.</summary>
    private async Task RefreshMeasuredEncodersAsync()
    {
        if (!Array.Exists(Encoders, e => e.Status == "testing"))
        {
            return;
        }

        try
        {
            var encoders = await _client.GetEncodersAsync();
            if (!encoders.AsSpan().SequenceEqual(Encoders))
            {
                Encoders = encoders;
                ConfigChanged?.Invoke();
            }
        }
        catch (EngineException)
        {
            // The next status poll reports the disconnection.
        }
    }

    private async Task RefreshActiveSourceAsync()
    {
        try
        {
            var active = await _client.GetActiveSourceAsync();
            if (active != ActiveSource)
            {
                ActiveSource = active;
                Changed?.Invoke();
            }
        }
        catch (EngineException)
        {
            // The next status poll reports the disconnection.
        }
    }

    /// <summary>Also called when the user turns recording off: that is not waited out.</summary>
    public void GoOffline()
    {
        _tracker.Reset();
        _clipsSaved = null;
        if (!Online)
        {
            return;
        }

        Status = null;
        ActiveSource = null;
        Changed?.Invoke();
    }
}
