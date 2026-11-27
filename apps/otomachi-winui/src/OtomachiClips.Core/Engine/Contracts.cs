using System.Text.Json.Serialization;

namespace OtomachiClips.Core.Engine;

// Mirror of crates/otomachi-ipc (protocol 1.0.0). Names go over the wire in snake_case.

public sealed record LastClip(string Id, string Path, double DurationSeconds, string Source);

public sealed record EngineStatus
{
    public string State { get; init; } = "Stopped";
    public int Fps { get; init; }
    public int BitrateKbps { get; init; }
    public int ReplayDurationSeconds { get; init; }
    public double BufferUsagePercent { get; init; }
    public bool IsRecording { get; init; }
    public string? Encoder { get; init; }
    public bool? EncoderHardware { get; init; }
    public string? LastError { get; init; }
    public string? Codec { get; init; }
    public string? Hotkey { get; init; }
    public bool HotkeyRegistered { get; init; }
    public ulong ClipsSaved { get; init; }
    public LastClip? LastClip { get; init; }
    public string? LastSaveError { get; init; }
    public string? Warning { get; init; }
    public string? EncoderAdapter { get; init; }
    public bool? GpuPath { get; init; }
    public string? CaptureTarget { get; init; }
}

public sealed record EngineConfig
{
    public int TargetFps { get; init; }
    public int TargetBitrateKbps { get; init; }
    public int ReplayDurationSeconds { get; init; }
    public string OutputPath { get; init; } = "";
    public string CaptureSourceId { get; init; } = "";
    public string? VideoCodec { get; init; }
    /// <summary><c>auto</c> or an encoder id from <see cref="EncoderEntry.Id"/>; empty from older engines.</summary>
    public string? VideoEncoder { get; init; }
    public string? Hotkey { get; init; }
    public bool ReplayEnabled { get; init; } = true;
    public bool SystemAudioEnabled { get; init; } = true;
    public bool MicEnabled { get; init; }
    public string? MicDeviceId { get; init; }
    public string? OutputResolution { get; init; }
    public string? QualityPreset { get; init; }
}

/// <summary>
/// Partial settings change: null keeps the current value. <c>MicDeviceId = ""</c> means the default
/// microphone and <c>OutputDir = ""</c> the library folder.
/// </summary>
public sealed record SettingsPatch
{
    public int? ReplayDurationSeconds { get; init; }
    public string? Hotkey { get; init; }
    public bool? ReplayEnabled { get; init; }
    public string? OutputDir { get; init; }
    public bool? SystemAudioEnabled { get; init; }
    public bool? MicEnabled { get; init; }
    public string? MicDeviceId { get; init; }
    public string? OutputResolution { get; init; }
    public string? QualityPreset { get; init; }
    public int? Fps { get; init; }
    public int? BitrateKbps { get; init; }
    public string? Codec { get; init; }
    /// <summary><c>auto</c> or an encoder id; it also sets the codec.</summary>
    public string? Encoder { get; init; }
}

/// <summary><paramref name="Kind"/> is <c>Monitor</c>, <c>Window</c> or <c>Application</c>.</summary>
public sealed record CaptureSource(string Id, string Name, string Kind, int[]? Resolution);

/// <summary><paramref name="Id"/> is the stable selection id (empty from older engines); <paramref name="Adapter"/> the GPU it runs on.</summary>
public sealed record EncoderEntry(string Codec, string Name, bool Hardware, string Vendor, string Id = "", string Adapter = "");

/// <summary><paramref name="Kind"/> is <c>render</c> or <c>capture</c>.</summary>
public sealed record AudioDevice(string Id, string Name, bool IsDefault, string Kind);

public sealed record SavedReplay(string ClipId, string Path);

public sealed record ActiveSource(string SourceId, int Width, int Height);

public sealed record ErrorBody(string Message);

[JsonSourceGenerationOptions(
    PropertyNamingPolicy = JsonKnownNamingPolicy.SnakeCaseLower,
    DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull)]
[JsonSerializable(typeof(EngineStatus))]
[JsonSerializable(typeof(EngineConfig))]
[JsonSerializable(typeof(SettingsPatch))]
[JsonSerializable(typeof(CaptureSource[]))]
[JsonSerializable(typeof(EncoderEntry[]))]
[JsonSerializable(typeof(AudioDevice[]))]
[JsonSerializable(typeof(SavedReplay))]
[JsonSerializable(typeof(ActiveSource))]
[JsonSerializable(typeof(ErrorBody))]
internal sealed partial class EngineJson : JsonSerializerContext;
