using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization.Metadata;

namespace OtomachiClips.Core.Engine;

/// <summary>The engine answered with an error, or its answer could not be understood.</summary>
public class EngineException : Exception
{
    public EngineException(string message, Exception? inner = null)
        : base(message, inner) => EngineMessage = message;

    /// <summary>The engine's own words, when <see cref="Exception.Message"/> says them plainly.</summary>
    public string EngineMessage { get; private init; }

    /// <summary>The engine turned a request down: told in plain words, its own kept.</summary>
    internal static EngineException Rejected(string engineMessage) =>
        new(Presentation.ErrorText.Rejected(engineMessage)) { EngineMessage = engineMessage };
}

/// <summary>The engine is not running or stopped answering.</summary>
public sealed class EngineOfflineException : EngineException
{
    public EngineOfflineException(Exception? inner = null)
        : base("La grabación no está disponible.", inner)
    {
    }
}

/// <summary>Client of otomachi-engine. One request per connection, like the Rust transport.</summary>
public sealed partial class EngineClient
{
    public const string DefaultPipeName = @"\\.\pipe\otomachi-engine";

    private const string PipePrefix = @"\\.\pipe\";
    private const int ErrorFileNotFound = 2;
    private static readonly TimeSpan ConnectTimeout = TimeSpan.FromSeconds(2);
    private static readonly TimeSpan RequestTimeout = TimeSpan.FromSeconds(10);

    // Saving muxes the whole buffer; switching the source restarts the pipeline.
    private static readonly TimeSpan SlowRequestTimeout = TimeSpan.FromSeconds(90);

    private long _sequence;

    public EngineClient(string? pipeName = null)
    {
        PipeName = string.IsNullOrWhiteSpace(pipeName) ? DefaultPipeName : pipeName;
    }

    public string PipeName { get; }

    public Task<EngineStatus> GetStatusAsync(CancellationToken cancel = default) =>
        StatusAsync("GetEngineStatus", null, RequestTimeout, cancel);

    public Task<EngineStatus> StartReplayAsync() => StatusAsync("StartReplay", null, SlowRequestTimeout);

    public Task<EngineStatus> StopCaptureAsync() => StatusAsync("StopCapture", null, SlowRequestTimeout);

    public Task<EngineStatus> ShutdownAsync() => StatusAsync("ShutdownEngine", null, RequestTimeout);

    public Task<EngineStatus> SetSourceAsync(string sourceId) =>
        StatusAsync("SetSource", new JsonObject { ["source_id"] = sourceId }, SlowRequestTimeout);

    public Task<EngineStatus> UpdateSettingsAsync(SettingsPatch patch) =>
        StatusAsync("UpdateSettings", JsonSerializer.SerializeToNode(patch, EngineJson.Default.SettingsPatch), SlowRequestTimeout);

    public Task<SavedReplay> SaveReplayAsync(string name, int durationSeconds, string source) =>
        SendAsync(
            "SaveReplay",
            new JsonObject { ["name"] = name, ["duration_seconds"] = durationSeconds, ["source"] = source },
            "ReplaySaved",
            EngineJson.Default.SavedReplay,
            SlowRequestTimeout);

    public Task<EngineConfig> GetConfigAsync() =>
        SendAsync("GetConfig", null, "ConfigResponse", EngineJson.Default.EngineConfig, RequestTimeout);

    public Task<CaptureSource[]> GetSourcesAsync() =>
        SendAsync("GetSources", null, "SourcesResponse", EngineJson.Default.CaptureSourceArray, RequestTimeout);

    public Task<SourcePreview> GetSourcePreviewAsync(string sourceId, CancellationToken cancel = default) =>
        SendAsync(
            "GetSourcePreview",
            new JsonObject { ["source_id"] = sourceId },
            "SourcePreviewResponse",
            EngineJson.Default.SourcePreview,
            SlowRequestTimeout,
            cancel);

    public Task<EncoderEntry[]> GetEncodersAsync() =>
        SendAsync("GetEncoders", null, "EncodersResponse", EngineJson.Default.EncoderEntryArray, SlowRequestTimeout);

    public Task<AudioDevice[]> GetAudioDevicesAsync() =>
        SendAsync("GetAudioDevices", null, "AudioDevicesResponse", EngineJson.Default.AudioDeviceArray, RequestTimeout);

    public Task<ActiveSource> GetActiveSourceAsync() =>
        SendAsync("GetActiveSource", null, "ActiveSourceResponse", EngineJson.Default.ActiveSource, RequestTimeout);

    private Task<EngineStatus> StatusAsync(string variant, JsonNode? body, TimeSpan timeout, CancellationToken cancel = default) =>
        SendAsync(variant, body, "EngineStatusResponse", EngineJson.Default.EngineStatus, timeout, cancel);

    private async Task<T> SendAsync<T>(
        string variant,
        JsonNode? body,
        string expected,
        JsonTypeInfo<T> typeInfo,
        TimeSpan timeout,
        CancellationToken cancel = default)
    {
        // Without this check ConnectAsync spins for its whole timeout while the engine is off.
        if (!PipeExists(PipeName))
        {
            throw new EngineOfflineException();
        }

        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancel);
        deadline.CancelAfter(timeout);
        try
        {
            var shortName = PipeName.StartsWith(PipePrefix, StringComparison.OrdinalIgnoreCase)
                ? PipeName[PipePrefix.Length..]
                : PipeName;
            var pipe = new NamedPipeClientStream(".", shortName, PipeDirection.InOut, PipeOptions.Asynchronous);
            await using (pipe.ConfigureAwait(false))
            {
                await pipe.ConnectAsync(ConnectTimeout, deadline.Token).ConfigureAwait(false);
                var request = Wire.Request((ulong)Interlocked.Increment(ref _sequence), variant, body);
                await pipe.WriteAsync(request, deadline.Token).ConfigureAwait(false);
                await pipe.FlushAsync(deadline.Token).ConfigureAwait(false);
                var response = await Wire.ReadFrameAsync(pipe, deadline.Token).ConfigureAwait(false);
                return Wire.Response(response, expected, typeInfo);
            }
        }
        catch (Exception e) when (e is IOException or TimeoutException or UnauthorizedAccessException
            || (e is OperationCanceledException && !cancel.IsCancellationRequested))
        {
            throw new EngineOfflineException(e);
        }
    }

    /// <summary>False only when no server instance exists; a busy pipe still counts as existing.</summary>
    private static bool PipeExists(string pipeName) =>
        WaitNamedPipe(pipeName, 1) || Marshal.GetLastPInvokeError() != ErrorFileNotFound;

    [LibraryImport("kernel32.dll", EntryPoint = "WaitNamedPipeW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool WaitNamedPipe(string name, uint timeoutMilliseconds);
}
