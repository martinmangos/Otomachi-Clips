using OtomachiClips.Core;
using Velopack;
using Velopack.Sources;

namespace OtomachiClips.App.Services;

public enum UpdateState
{
    Idle,
    Checking,
    UpToDate,
    Ready,
    Failed,

    /// <summary>Running from a build folder or the portable zip without Velopack: nothing to update.</summary>
    NotInstalled,
}

/// <summary>
/// Looks for a newer release and downloads it. It is installed only when the user asks, because
/// installing stops the engine and with it the replay.
/// </summary>
public sealed class Updates
{
    private const string RepositoryUrl = "https://github.com/martinmangos/Otomachi-Clips";

    /// <summary>A folder or URL with a Velopack feed, used instead of GitHub to test updates.</summary>
    private const string SourceVariable = "OTOMACHI_UPDATE_URL";

    private readonly UpdateManager _manager;
    private UpdateInfo? _ready;

    public Updates()
    {
        _manager = Environment.GetEnvironmentVariable(SourceVariable) is { Length: > 0 } source
            ? new UpdateManager(source)
            : new UpdateManager(new GithubSource(RepositoryUrl, accessToken: null, prerelease: false));
        State = _manager.IsInstalled ? UpdateState.Idle : UpdateState.NotInstalled;
    }

    /// <summary>Raised on the thread that called <see cref="CheckAsync"/>.</summary>
    public event Action? Changed;

    public UpdateState State { get; private set; }

    public string CurrentVersion =>
        _manager.CurrentVersion?.ToString() ?? typeof(Updates).Assembly.GetName().Version?.ToString(3) ?? "?";

    public string? ReadyVersion => _ready?.TargetFullRelease.Version.ToString();

    /// <summary>Failures are logged and shown; they never stop the app.</summary>
    public async Task CheckAsync()
    {
        if (State is UpdateState.NotInstalled or UpdateState.Checking or UpdateState.Ready)
        {
            return;
        }

        Move(UpdateState.Checking);
        try
        {
            if (await _manager.CheckForUpdatesAsync() is not { } update)
            {
                Move(UpdateState.UpToDate);
                return;
            }

            await _manager.DownloadUpdatesAsync(update);
            _ready = update;
            Log.Info($"actualización {ReadyVersion} descargada");
            Move(UpdateState.Ready);
        }
        catch (Exception e)
        {
            // Network, HTTP (no releases yet, private repository) or a damaged package.
            Log.Warn($"no se pudo buscar actualizaciones: {e.Message}");
            Move(UpdateState.Failed);
        }
    }

    /// <summary>Ends this process; the updater installs the download and starts the new version.</summary>
    public void ApplyAndRestart()
    {
        if (_ready is { } update)
        {
            _manager.ApplyUpdatesAndRestart(update.TargetFullRelease);
        }
    }

    private void Move(UpdateState state)
    {
        State = state;
        Changed?.Invoke();
    }
}
