using System.Globalization;

namespace OtomachiClips.Core.Presentation;

/// <summary>The plain lists of the settings page; the cards are in <see cref="Choices"/>.</summary>
public static class SettingsOptions
{
    public static IReadOnlyList<(string Value, string Label)> Resolution { get; } =
        [("native", "La de tu pantalla"), ("1080p", "1080p (Full HD)"), ("720p", "720p (HD)")];

    private static readonly int[] ReplaySeconds = [15, 30, 60];
    private static readonly int[] Rates = [30, 60, 120];

    /// <summary>Replay lengths; the engine rejects more than one minute (ADR-027).</summary>
    public static IEnumerable<(string Value, string Label)> Durations(int configured) =>
        ReplaySeconds.Append(configured).Distinct().Order().Select(s => (Number(s), Format.Duration(s)));

    public static IEnumerable<(string Value, string Label)> FrameRates(int configured) =>
        Rates.Append(configured).Distinct().Order().Select(r => (Number(r), Number(r)));

    public static string Number(int value) => value.ToString(CultureInfo.InvariantCulture);
}
