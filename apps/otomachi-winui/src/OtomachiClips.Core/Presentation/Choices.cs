using System.Globalization;
using OtomachiClips.Core.Engine;

namespace OtomachiClips.Core.Presentation;

/// <summary>One option of a list of cards: a title, what it means and an optional tag.</summary>
public sealed record Choice(string Value, string Title, string Description, string Tag = "", bool Enabled = true);

/// <summary>The quality and video format cards, in everyday words (ADR-034).</summary>
public static class Choices
{
    /// <summary>The engine's presets (<c>QUALITY_PRESETS</c>) with their video bitrate.</summary>
    private static readonly (string Value, string Title, string Description, int Kbps, string Tag)[] Presets =
    [
        ("rendimiento", "Ligera", "30 FPS · para equipos modestos", 8_000, ""),
        ("equilibrado", "Equilibrada", "60 FPS · fluida y nítida", 16_000, "Recomendada"),
        ("alta", "Máxima", "60 FPS · la más nítida", 30_000, ""),
    ];

    public const string CustomQuality = "personalizado";

    private static readonly string[] CodecOrder = ["h264", "hevc", "av1"];

    /// <summary>The name of a quality preset, for summaries.</summary>
    public static string QualityName(string? preset) =>
        Array.Find(Presets, p => p.Value == preset) is { Title: { } title } ? title : "Personalizada";

    /// <summary>About how big one clip of <paramref name="seconds"/> is.</summary>
    public static string ClipSize(int kilobitsPerSecond, int seconds)
    {
        var megabytes = Math.Max(1, (int)Math.Round(kilobitsPerSecond / 8.0 * seconds / 1000.0));
        return string.Create(
            CultureInfo.InvariantCulture,
            $"unos {megabytes} MB por clip de {Format.Duration(seconds)}");
    }

    public static IReadOnlyList<Choice> Quality(int replaySeconds)
    {
        var choices = Presets
            .Select(p => new Choice(p.Value, p.Title, $"{p.Description} · {ClipSize(p.Kbps, replaySeconds)}", p.Tag))
            .ToList();
        choices.Add(new Choice(CustomQuality, "Personalizada", "Elige los FPS y la nitidez a tu gusto"));
        return choices;
    }

    /// <summary>
    /// The formats this PC can record, with what was measured on it (ADR-033). The configured one is
    /// always listed.
    /// </summary>
    public static IReadOnlyList<Choice> Formats(string configured, IReadOnlyList<EncoderEntry> encoders)
    {
        var choices = new List<Choice>();
        foreach (var codec in CodecOrder)
        {
            var hardware = encoders.FirstOrDefault(e => e.Codec == codec && e.Hardware);
            var broken = hardware is null && encoders.Any(e => e.Codec == codec && e.Status == "unavailable");
            if (hardware is null && !broken && codec != configured)
            {
                continue;
            }

            choices.Add(FormatChoice(codec, hardware, broken, encoders.Count == 0));
        }

        return choices;
    }

    private static Choice FormatChoice(string codec, EncoderEntry? hardware, bool broken, bool unknown)
    {
        var (title, description) = codec switch
        {
            "hevc" => ("Más nitidez (HEVC)",
                "Se ve mejor ocupando lo mismo. Para verlo en Windows puede hacer falta una extensión de Microsoft Store."),
            "av1" => ("Lo más nuevo (AV1)", "La mejor imagen para su tamaño. Algunas apps todavía no lo abren."),
            _ => ("Compatible (H.264)", "Se reproduce en casi cualquier app y dispositivo."),
        };
        if (hardware is null)
        {
            var reason = broken ? "No funciona en este equipo."
                : unknown ? "Comprobando tu equipo…"
                : "Tu tarjeta gráfica no lo admite.";
            return new Choice(codec, title, reason, "", Enabled: false);
        }

        return hardware.Status switch
        {
            "testing" => new Choice(codec, title, description, "Comprobando…"),
            "slow" => new Choice(codec, title,
                $"En tu equipo va lento ({hardware.Fps1080p} FPS a 1080p): los clips se verían con saltos.",
                "Lento aquí"),
            _ => new Choice(codec, title, description, codec == "h264" ? "Recomendado" : ""),
        };
    }
}
