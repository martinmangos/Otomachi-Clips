namespace OtomachiClips.Core;

/// <summary>
/// Small append-only log next to the engine's log (<c>%APPDATA%\OtomachiClips\logs\app.log</c>).
/// The files before it are kept as <c>app.log.1</c> to <c>.9</c>, so that a report still has the run
/// that failed (ADR-050). Logging never throws.
/// </summary>
public static class Log
{
    /// <summary>Files kept, the current one included.</summary>
    internal const int Kept = 10;

    /// <summary>A file this big is set aside and a new one started: 20 MB in all.</summary>
    internal const long MaxBytes = 2 * 1024 * 1024;

    private static readonly Lock Gate = new();
    private static string? _path;

    public static void Start(string directory)
    {
        lock (Gate)
        {
            try
            {
                Directory.CreateDirectory(directory);
                var path = Path.Combine(directory, "app.log");
                SetAside(path);
                _path = path;
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
                _path = null;
            }
        }
    }

    /// <summary>
    /// Makes room for a new file: it becomes <c>.1</c>, <c>.1</c> becomes <c>.2</c>, and the oldest
    /// is lost.
    /// </summary>
    internal static void SetAside(string path)
    {
        if (!File.Exists(path))
        {
            return;
        }

        for (var n = Kept - 2; n >= 1; n--)
        {
            if (File.Exists($"{path}.{n}"))
            {
                File.Move($"{path}.{n}", $"{path}.{n + 1}", overwrite: true);
            }
        }

        File.Move(path, $"{path}.1", overwrite: true);
    }

    public static void Info(string message) => Write("INFO", message);

    public static void Warn(string message) => Write("WARN", message);

    public static void Error(string message, Exception? exception = null) =>
        Write("ERROR", exception is null ? message : $"{message}: {exception}");

    private static void Write(string level, string message)
    {
        try
        {
            lock (Gate)
            {
                if (_path is null)
                {
                    return;
                }

                if (new FileInfo(_path) is { Exists: true, Length: >= MaxBytes })
                {
                    SetAside(_path);
                }

                File.AppendAllText(_path, $"{DateTime.UtcNow:O} {level} {message}{Environment.NewLine}");
            }
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            // The log is best effort.
        }
    }
}
