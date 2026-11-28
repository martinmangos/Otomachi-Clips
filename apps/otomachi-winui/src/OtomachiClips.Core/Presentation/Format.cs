using System.Globalization;
using OtomachiClips.Core.Engine;

namespace OtomachiClips.Core.Presentation;

/// <summary>Texts shared by the pages, the tray and the notices.</summary>
public static class Format
{
    public const string AutoSourceId = "auto";

    private static readonly CultureInfo Spanish = CultureInfo.GetCultureInfo("es-ES");

    /// <summary>30 → "30 s", 120 → "2 min", 90 → "1 min 30 s".</summary>
    public static string Duration(int seconds)
    {
        var (minutes, rest) = Math.DivRem(Math.Max(seconds, 0), 60);
        if (minutes == 0)
        {
            return $"{rest} s";
        }

        return rest == 0 ? $"{minutes} min" : $"{minutes} min {rest} s";
    }

    /// <summary>Playback style, truncating like video controls: "0:54", "1:02:03".</summary>
    public static string Clock(double seconds)
    {
        if (!double.IsFinite(seconds) || seconds < 0)
        {
            return "—";
        }

        var time = TimeSpan.FromSeconds(Math.Floor(seconds));
        return time.TotalHours >= 1
            ? string.Create(CultureInfo.InvariantCulture, $"{(int)time.TotalHours}:{time.Minutes:00}:{time.Seconds:00}")
            : string.Create(CultureInfo.InvariantCulture, $"{time.Minutes}:{time.Seconds:00}");
    }

    public static string Bytes(long bytes)
    {
        string[] units = ["B", "KiB", "MiB", "GiB"];
        double value = bytes;
        var unit = 0;
        while (value >= 1024 && unit < units.Length - 1)
        {
            value /= 1024;
            unit++;
        }

        return value.ToString(unit == 0 ? "0" : "0.0", CultureInfo.InvariantCulture) + " " + units[unit];
    }

    /// <summary>One AAC track, whether it comes from the loopback, the mic or both.</summary>
    public const int AudioKbps = 160;

    /// <summary>CBR estimate: (video + audio) kbps × 1000 / 8 × seconds.</summary>
    public static long EstimatedClipBytes(int bitrateKbps, int seconds, bool audio)
    {
        if (bitrateKbps <= 0 || seconds <= 0)
        {
            return 0;
        }

        var kbps = (long)bitrateKbps + (audio ? AudioKbps : 0);
        return kbps * 1000 / 8 * seconds;
    }

    /// <summary>"≈ 188 MB" / "≈ 1,2 GB" in decimal units with the app's comma.</summary>
    public static string EstimatedClipSize(long bytes)
    {
        string[] units = ["B", "kB", "MB", "GB", "TB"];
        double value = Math.Max(bytes, 0);
        var unit = 0;
        while (value >= 1000 && unit < units.Length - 1)
        {
            value /= 1000;
            unit++;
        }

        var format = unit == 0 || value >= 100 ? "0" : "0.0";
        return $"≈ {value.ToString(format, Spanish)} {units[unit]}";
    }

    /// <summary>Bitrate a preset selects, so the estimate can change before the engine replies.</summary>
    public static int PresetBitrateKbps(string preset) => preset switch
    {
        "rendimiento" => 8_000,
        "equilibrado" => 16_000,
        "alta" => 30_000,
        _ => 0, // personalizado: the NumberBox is the source of truth
    };

    /// <summary>Mbps as shown in the estimate line, with a decimal comma when needed.</summary>
    public static string Mbps(int kbps) => (kbps / 1000.0).ToString("0.##", Spanish);

    /// <summary>Local date of a nanosecond Unix timestamp.</summary>
    public static string Date(long nanoseconds)
    {
        if (nanoseconds <= 0)
        {
            return "fecha desconocida";
        }

        var date = DateTimeOffset.FromUnixTimeMilliseconds(nanoseconds / 1_000_000).ToLocalTime();
        return date.ToString("d MMM yyyy, HH:mm", Spanish);
    }

    public static string DefaultClipName(DateTime now) =>
        "clip-" + now.ToString("yyyyMMdd-HHmmss", CultureInfo.InvariantCulture);

    public static string StateLabel(string state) => state switch
    {
        "Capturing" => "Capturando",
        "Ready" => "Listo",
        "Recovering" => "Recuperando la captura…",
        "Failed" => "Error",
        "Stopped" => "Detenido",
        _ => state,
    };

    /// <summary>Some drivers register their name with a mis-encoded "®".</summary>
    public static string EncoderName(string name) => name.Replace("Â®", "®", StringComparison.Ordinal);

    public static string CodecShortName(string codec) => codec switch
    {
        "h264" => "H.264",
        "hevc" => "HEVC",
        "av1" => "AV1",
        _ => codec,
    };

    public static string CodecLongName(string codec) => codec == "hevc" ? "HEVC (H.265)" : CodecShortName(codec);

    /// <summary>The Microsoft Store extension needed to play a codec, if any.</summary>
    public static string? CodecExtension(string? codec) => codec switch
    {
        "hevc" => "HEVC Video Extensions",
        "av1" => "AV1 Video Extension",
        _ => null,
    };

    public static string SourceName(string? id, IReadOnlyList<CaptureSource> sources)
    {
        if (id == AutoSourceId)
        {
            return "Juego automático";
        }

        if (sources.FirstOrDefault(s => s.Id == id) is { Name.Length: > 0 } source)
        {
            return source.Name;
        }

        if (id is not null && id.StartsWith("process:", StringComparison.Ordinal))
        {
            return $"Ventana: {id[8..]} (cerrada)";
        }

        return id ?? "";
    }

    /// <summary>"Pantalla 1, 1920×1080 60 fps, HEVC (NVIDIA HEVC Encoder MFT)".</summary>
    public static string RecordingSummary(EngineStatus status, ActiveSource? active, EngineConfig? config, IReadOnlyList<CaptureSource> sources)
    {
        var sourceId = active?.SourceId is { Length: > 0 } id ? id : config?.CaptureSourceId;
        var name = SourceName(sourceId, sources);
        var size = active is { Width: > 0, Height: > 0 } ? $"{active.Width}×{active.Height} " : "";
        var parts = new List<string> { name.Length > 0 ? name : "pantalla", $"{size}{status.Fps} fps" };
        if (status.Codec is { Length: > 0 } codec)
        {
            var label = CodecShortName(codec);
            parts.Add(status.Encoder is { Length: > 0 } encoder ? $"{label} ({EncoderName(encoder)})" : label);
        }

        return string.Join(", ", parts);
    }

    /// <summary>What the dashboard must warn about. A null status means the engine is offline.</summary>
    public static IReadOnlyList<(bool IsError, string Text)> Problems(EngineStatus? status)
    {
        if (status is null)
        {
            return [(true, "No hay conexión con el motor. Pulsa «Reconectar» o vuelve a abrir OtomachiClips.")];
        }

        var problems = new List<(bool, string)>();
        if (!string.IsNullOrEmpty(status.LastError))
        {
            problems.Add((true, status.LastError));
        }

        if (!string.IsNullOrEmpty(status.LastSaveError))
        {
            problems.Add((true, $"No se pudo guardar el último clip: {status.LastSaveError}"));
        }

        if (!string.IsNullOrEmpty(status.Warning))
        {
            problems.Add((false, status.Warning));
        }

        if (!string.IsNullOrEmpty(status.Hotkey) && !status.HotkeyRegistered)
        {
            problems.Add((false, "El atajo no está activo: elige otro en Ajustes."));
        }

        return problems;
    }
}
