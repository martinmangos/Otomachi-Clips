using OtomachiClips.Core.Engine;

namespace OtomachiClips.Core.Presentation;

/// <summary>What the home page says about the recording.</summary>
public static class HomeText
{
    public static string Headline(EngineStatus? status) => status switch
    {
        null => "La grabación no está disponible",
        { State: "Recovering" } => "Recuperando la grabación…",
        { IsRecording: true } => "Instant Replay activado",
        _ => "Instant Replay en pausa",
    };

    /// <summary>
    /// Whether there is anything to save: recording, with video already in memory. Right after
    /// recording starts, or changes what it records, there is none for a moment.
    /// </summary>
    public static bool CanSave(EngineStatus? status) => status is { IsRecording: true, BufferUsagePercent: > 0 };

    /// <summary>"60 FPS · Calidad equilibrada".</summary>
    public static string Quality(EngineStatus status, EngineConfig? config) =>
        config?.QualityPreset is { Length: > 0 } preset && preset != Choices.CustomQuality
            ? $"{status.Fps} FPS · Calidad {Choices.QualityName(preset).ToLowerInvariant()}"
            : $"{status.Fps} FPS · Calidad personalizada";

    /// <summary>
    /// How much is ready to save, in steps of 5 %: every change of the bar animates, which costs far
    /// more than polling.
    /// </summary>
    public static (double Percent, string Text) Memory(EngineStatus status)
    {
        var raw = Math.Clamp(status.BufferUsagePercent, 0, 100);
        var percent = raw >= 99 ? 100 : Math.Floor(raw / 5) * 5;
        var total = Format.Duration(status.ReplayDurationSeconds);
        var ready = (int)Math.Round(status.ReplayDurationSeconds * percent / 100);
        return (percent, percent >= 100
            ? $"Listo para guardar: {total} completos"
            : $"En memoria: {Format.Duration(ready)} de {total}");
    }

    /// <summary>The keys of a shortcut as printed on a Spanish keyboard.</summary>
    public static IReadOnlyList<string> Keys(string? combo) =>
        string.IsNullOrWhiteSpace(combo)
            ? []
            : [.. combo.Split('+', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
                .Select(key => key.Equals("Shift", StringComparison.OrdinalIgnoreCase) ? "Mayús" : key)];
}
