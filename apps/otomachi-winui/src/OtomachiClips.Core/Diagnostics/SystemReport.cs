using System.Globalization;
using System.Text;
using Microsoft.Win32;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Settings;

namespace OtomachiClips.Core.Diagnostics;

/// <summary>What the app knows while it runs; the engine's part is null or empty when offline.</summary>
public sealed record DiagnosticFacts(string AppVersion, EngineStatus? Status, IReadOnlyList<CaptureSource> Sources);

/// <summary>The two summaries of a report: this PC and the settings. Neither is redacted yet.</summary>
internal static class SystemReport
{
    /// <summary>
    /// The settings that go into a report, by name: anything else in the file stays out, so a new
    /// setting is private until it is listed here.
    /// </summary>
    private static readonly string[] SharedSettings =
    [
        "replay_duration_seconds", "replay_mode", "encoding_resolution", "target_fps",
        "target_bitrate_kbps", "quality_preset", "hotkey_save", "capture_source_id",
        "system_audio_enabled", "mic_enabled", "output_resolution", "replay_enabled",
        "allow_software_encoder", "video_codec", "capture_gpu",
    ];

    public static string Computer(DiagnosticFacts facts, string clipsFolder)
    {
        var text = new StringBuilder();
        void Add(string name, object? value) =>
            text.Append(CultureInfo.InvariantCulture, $"{name}: {value ?? "—"}\n");

        Add("Fecha", DateTimeOffset.Now.ToString("yyyy-MM-dd HH:mm zzz", CultureInfo.InvariantCulture));
        Add("Versión de OtomachiClips", facts.AppVersion);
        Add("Windows", Environment.OSVersion.VersionString);
        Add("Procesador", ProcessorName());
        Add("Hilos", Environment.ProcessorCount);
        Add("Memoria (GB)", Gigabytes(GC.GetGCMemoryInfo().TotalAvailableMemoryBytes));
        Add("Espacio libre donde van los clips (GB)", FreeSpace(clipsFolder));

        foreach (var screen in facts.Sources.Where(s => s.Kind == "Monitor"))
        {
            var size = screen.Resolution is [var width, var height] ? $"{width}×{height}" : "?";
            var kind = screen.Internal ? "integrada" : screen.Model ?? "externa";
            Add("Pantalla", $"{size}, {kind}{(screen.Primary ? ", principal" : "")}");
        }

        if (facts.Status is not { } status)
        {
            Add("Grabación", "no respondía al crear el informe");
            return text.ToString();
        }

        Add("Estado de la grabación", status.State);
        Add("Codificador", status.Encoder);
        Add("Codificador por hardware", status.EncoderHardware);
        Add("Formato", status.Codec);
        Add("FPS", status.Fps);
        Add("Bitrate (kbps)", status.BitrateKbps);
        Add("Último error", status.LastError);
        Add("Último error al guardar", status.LastSaveError);
        Add("Aviso", status.Warning);
        return text.ToString();
    }

    public static string Settings(string configPath, UiPrefs prefs)
    {
        var text = new StringBuilder("# Grabación\n");
        var values = ReadSettings(configPath);
        if (values.Count == 0)
        {
            text.Append("(sin archivo de ajustes)\n");
        }

        foreach (var name in SharedSettings.Where(values.ContainsKey))
        {
            text.Append(CultureInfo.InvariantCulture, $"{name} = {values[name]}\n");
        }

        static string YesNo(bool value) => value ? "sí" : "no";
        text.Append(CultureInfo.InvariantCulture, $"carpeta de clips elegida = {YesNo(values.ContainsKey("output_dir"))}\n")
            .Append(CultureInfo.InvariantCulture, $"micrófono elegido = {YesNo(values.ContainsKey("mic_device_id"))}\n")
            .Append("\n# Aplicación\n")
            .Append(CultureInfo.InvariantCulture, $"aviso al guardar = {YesNo(prefs.Overlay)}\n")
            .Append(CultureInfo.InvariantCulture, $"sonido al guardar = {YesNo(prefs.Sound)}\n")
            .Append(CultureInfo.InvariantCulture, $"volumen = {prefs.SoundVolume}\n")
            .Append(CultureInfo.InvariantCulture, $"subida configurada = {YesNo(prefs.UploadConfigured)}\n")
            .Append(CultureInfo.InvariantCulture, $"subida automática = {YesNo(prefs.UploadAuto)}\n");
        return text.ToString();
    }

    /// <summary>The folder the user chose for clips, if the settings file names one.</summary>
    public static string? ChosenClipFolder(string configPath) =>
        ReadSettings(configPath).TryGetValue("output_dir", out var raw) ? Unquote(raw) : null;

    /// <summary>The top-level <c>name = value</c> lines of the engine's TOML, values as written.</summary>
    private static Dictionary<string, string> ReadSettings(string configPath)
    {
        var values = new Dictionary<string, string>(StringComparer.Ordinal);
        string[] lines;
        try
        {
            lines = File.ReadAllLines(configPath);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            return values;
        }

        foreach (var line in lines.Select(l => l.Trim()).TakeWhile(l => !l.StartsWith('[')))
        {
            var separator = line.IndexOf('=', StringComparison.Ordinal);
            if (separator > 0 && !line.StartsWith('#'))
            {
                values[line[..separator].Trim()] = line[(separator + 1)..].Trim();
            }
        }

        return values;
    }

    private static string Unquote(string raw) => raw switch
    {
        ['\'', .. var literal, '\''] => literal,
        ['"', .. var basic, '"'] => basic.Replace(@"\\", @"\", StringComparison.Ordinal),
        _ => raw,
    };

    private static string? ProcessorName() =>
        Registry.GetValue(
            @"HKEY_LOCAL_MACHINE\HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
            null) as string;

    private static string Gigabytes(long bytes) =>
        (bytes / (1024.0 * 1024 * 1024)).ToString("0.0", CultureInfo.InvariantCulture);

    private static string? FreeSpace(string folder)
    {
        try
        {
            return Path.GetPathRoot(Path.GetFullPath(folder)) is { Length: > 0 } root
                ? Gigabytes(new DriveInfo(root).AvailableFreeSpace)
                : null;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or ArgumentException)
        {
            return null; // a network folder, or a drive that is gone
        }
    }
}
