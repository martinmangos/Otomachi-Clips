using System.IO.Compression;
using System.Text;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Settings;
using OtomachiClips.Core.Upload;

namespace OtomachiClips.Core.Diagnostics;

/// <summary>
/// The report a user can send when something fails: one ZIP, made only when they ask and kept where
/// they choose. Nothing sends it (ADR-050).
/// </summary>
public static class DiagnosticBundle
{
    /// <summary>The end of a bigger log is kept: logs from before the size limit could be huge.</summary>
    private const int MaxLogBytes = 4 * 1024 * 1024;

    private const string ProbeFile = "encoder-capabilities.json";

    private const string ReadMe =
        """
        Informe de diagnóstico de OtomachiClips

        Qué lleva:
        - registros/  eventos de grabación, guardado, recuperación y muestras de memoria
        - equipo.txt  Windows, procesador, memoria, pantallas y estado de la grabación
        - ajustes.txt los ajustes de grabación y de la aplicación
        - codificadores.json (si existe) qué puede codificar este equipo

        Qué no lleva: clips, imágenes, sonido, la lista de tus clips ni la clave de subida.

        Antes de guardarlo se ocultan los títulos de ventanas, las direcciones y correos, tu nombre
        de usuario, el nombre del equipo y las carpetas que hayas elegido. Sí pueden verse los
        nombres de los programas que grabaste (por ejemplo, juego.exe), el modelo de tus pantallas
        y las horas de uso.

        Ningún filtro es perfecto: puedes abrir estos archivos y revisarlos antes de enviarlos.
        Este archivo no se ha enviado a ningún sitio. Solo lo recibe quien tú elijas.
        """;

    private static readonly string[] LogBaseNames = ["engine.log", "app.log"];

    /// <summary>The files that may go in, by exact name: never "whatever is in the folder".</summary>
    private static IEnumerable<string> LogNames() =>
        LogBaseNames.SelectMany(name =>
            Enumerable.Range(0, Log.Kept).Select(n => n == 0 ? name : $"{name}.{n}"));

    /// <summary>What to hide on this PC, from its names and the user's settings.</summary>
    public static PrivateValues PrivateValuesOfThisPc(AppPaths paths, string clipsFolder)
    {
        var prefs = UiPrefs.Load(paths.UiPrefsPath);
        var folders = new[] { SystemReport.ChosenClipFolder(paths.ConfigPath), clipsFolder }
            .OfType<string>()
            .Where(f => !f.Equals(AppPaths.DefaultClipDir, StringComparison.OrdinalIgnoreCase))
            .Distinct(StringComparer.OrdinalIgnoreCase)
            .ToList();
        var server = MediaHostClient.ConfiguredOrigin;
        var secrets = new[] { prefs.UploadApiKey, server.GetLeftPart(UriPartial.Authority), server.Host };

        return new PrivateValues(
            Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
            Environment.UserName,
            Environment.MachineName,
            folders,
            secrets);
    }

    /// <summary>Writes the ZIP at <paramref name="destination"/>, replacing what is there.</summary>
    public static void Write(
        string destination, AppPaths paths, string clipsFolder, DiagnosticFacts facts, Redactor redactor)
    {
        var folder = Path.GetDirectoryName(Path.GetFullPath(destination))!;
        var partial = Path.Combine(folder, $".otomachi-{Guid.NewGuid():N}.part");
        var ownsPartial = false;
        try
        {
            using (var file = new FileStream(partial, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                ownsPartial = true;
                using var zip = new ZipArchive(file, ZipArchiveMode.Create);
                Add(zip, "LEEME.txt", ReadMe);
                Add(zip, "equipo.txt", redactor.Text(SystemReport.Computer(facts, clipsFolder)));
                var prefs = UiPrefs.Load(paths.UiPrefsPath);
                Add(zip, "ajustes.txt", redactor.Text(SystemReport.Settings(paths.ConfigPath, prefs)));

                var probe = Path.Combine(Path.GetDirectoryName(paths.ConfigPath)!, ProbeFile);
                if (ReadEnd(probe) is { } capabilities)
                {
                    Add(zip, "codificadores.json", redactor.Text(capabilities));
                }

                foreach (var name in LogNames())
                {
                    if (ReadEnd(Path.Combine(paths.LogDirectory, name)) is { } log)
                    {
                        Add(zip, $"registros/{name}", redactor.Text(log));
                    }
                }
            }

            File.Move(partial, destination, overwrite: true);
        }
        finally
        {
            if (ownsPartial && File.Exists(partial))
            {
                File.Delete(partial);
            }
        }
    }

    /// <summary>The end of a file others may still be writing; null if it cannot be read.</summary>
    private static string? ReadEnd(string path)
    {
        try
        {
            using var file = new FileStream(
                path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            var cut = file.Length > MaxLogBytes;
            if (cut)
            {
                file.Seek(-MaxLogBytes, SeekOrigin.End);
            }

            using var reader = new StreamReader(file, Encoding.UTF8);
            if (cut)
            {
                // Half a line could be the half the filter needs to recognise what is in it.
                reader.ReadLine();
            }

            return reader.ReadToEnd();
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            return null;
        }
    }

    private static void Add(ZipArchive zip, string name, string content)
    {
        using var writer = new StreamWriter(zip.CreateEntry(name, CompressionLevel.Optimal).Open(), Encoding.UTF8);
        writer.Write(content);
    }
}
