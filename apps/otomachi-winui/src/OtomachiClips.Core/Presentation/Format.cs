using System.Globalization;
using OtomachiClips.Core.Engine;

namespace OtomachiClips.Core.Presentation;

/// <summary>Texts shared by the pages, the tray and the notices.</summary>
public static class Format
{
    public const string AutoSourceId = "auto";

    /// <summary>The main monitor, followed if Windows gets another one.</summary>
    public const string PrimarySourceId = "primary";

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
        "Capturing" => "Grabando",
        "Ready" => "En pausa",
        "Recovering" => "Recuperando la grabación…",
        "Failed" => "Con un error",
        "Stopped" => "Detenida",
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

    /// <summary>What the dashboard must warn about. A null status means the engine is offline.</summary>
    public static IReadOnlyList<(bool IsError, string Text)> Problems(EngineStatus? status)
    {
        if (status is null)
        {
            return [(true, "La grabación no está disponible. Pulsa «Reconectar» o vuelve a abrir OtomachiClips.")];
        }

        var problems = new List<(bool, string)>();
        if (!string.IsNullOrEmpty(status.LastError))
        {
            problems.Add(ErrorText.Status(status.LastError));
        }

        // "Nothing to save yet" stops being true once there is video: the engine keeps the
        // message until the next save, so it is not shown past that.
        if (status.LastSaveError is { Length: > 0 } save &&
            !(ErrorText.IsNothingToSaveYet(save) && HomeText.CanSave(status)))
        {
            problems.Add((true, $"No se pudo guardar el último clip. {ErrorText.Rejected(save)}"));
        }

        if (status.CaptureGpu is { HighPerformanceFailed: true })
        {
            problems.Add((false, GpuText.Failed));
        }

        if (!string.IsNullOrEmpty(status.Warning))
        {
            problems.Add((false, ErrorText.Warning(status.Warning)));
        }

        if (!string.IsNullOrEmpty(status.Hotkey) && !status.HotkeyRegistered)
        {
            problems.Add((false, "El atajo no está activo: elige otro en Ajustes."));
        }

        return problems;
    }
}
