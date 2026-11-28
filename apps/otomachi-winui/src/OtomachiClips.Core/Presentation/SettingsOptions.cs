using System.Globalization;
using OtomachiClips.Core.Engine;

namespace OtomachiClips.Core.Presentation;

/// <summary>The choices the settings page offers, from the engine's config and catalog.</summary>
public static class SettingsOptions
{
    public static IReadOnlyList<(string Value, string Label)> Quality { get; } =
        [("rendimiento", "Rendimiento"), ("equilibrado", "Equilibrado"), ("alta", "Alta"), ("personalizado", "Personalizado")];

    public static IReadOnlyList<(string Value, string Label)> Resolution { get; } =
        [("native", "Nativa"), ("1080p", "1080p"), ("720p", "720p")];

    private static readonly int[] ReplaySeconds = [15, 30, 60];
    private static readonly int[] Rates = [30, 60, 120];
    private static readonly string[] CodecOrder = ["h264", "hevc", "av1"];

    /// <summary>Replay lengths; the engine rejects more than one minute (ADR-027).</summary>
    public static IEnumerable<(string Value, string Label)> Durations(int configured) =>
        ReplaySeconds.Append(configured).Distinct().Order().Select(s => (Number(s), Format.Duration(s)));

    public static IEnumerable<(string Value, string Label)> FrameRates(int configured) =>
        Rates.Append(configured).Distinct().Order().Select(r => (Number(r), Number(r)));

    public static string Number(int value) => value.ToString(CultureInfo.InvariantCulture);

    /// <summary>
    /// Codecs this PC can encode in hardware, labelled with the encoder and with what was measured
    /// on it (ADR-033); the configured one is always listed. Until the measurement ends the engine
    /// lists the registered encoders, those of the capture adapter first.
    /// </summary>
    public static IReadOnlyList<(string Value, string Label)> Codecs(string configured, IReadOnlyList<EncoderEntry> encoders)
    {
        var options = new List<(string, string)>();
        foreach (var codec in CodecOrder)
        {
            var hardware = encoders.FirstOrDefault(e => e.Codec == codec && e.Hardware);
            if (hardware is null && codec != configured)
            {
                continue;
            }

            options.Add((codec, $"{Format.CodecLongName(codec)} — {Describe(codec, hardware, encoders)}"));
        }

        return options;
    }

    private static string Describe(string codec, EncoderEntry? hardware, IReadOnlyList<EncoderEntry> encoders)
    {
        if (hardware is null)
        {
            return encoders.Count == 0 ? "detectando…"
                : encoders.Any(e => e.Codec == codec && e.Status == "unavailable") ? "no funciona en este equipo"
                : "sin encoder hardware";
        }

        var name = Format.EncoderName(hardware.Name);
        // The verdict goes first: the combo box cuts long encoder names at the end.
        return hardware.Status switch
        {
            "testing" => $"comprobando… · {name}",
            "slow" => $"lento: {hardware.Fps1080p} FPS a 1080p · {name}",
            _ => name,
        };
    }

    /// <summary>Monitors first, then automatic game capture, then windows when asked for.</summary>
    public static IReadOnlyList<(string Value, string Label)> Screens(IReadOnlyList<CaptureSource> sources, bool showWindows)
    {
        static string Label(CaptureSource s) => s.Resolution is [var w, var h] ? $"{s.Name} · {w}×{h}" : s.Name;

        var options = sources.Where(s => s.Kind == "Monitor").Select(s => (s.Id, Label(s))).ToList();
        options.Add((Format.AutoSourceId, "Juego automático"));
        if (showWindows)
        {
            options.AddRange(sources.Where(s => s.Kind != "Monitor").Select(s => (s.Id, $"Ventana: {Label(s)}")));
        }

        return options;
    }
}
