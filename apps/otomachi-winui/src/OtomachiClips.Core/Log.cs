namespace OtomachiClips.Core;

/// <summary>
/// Small append-only log next to the engine's log (<c>%APPDATA%\OtomachiClips\logs\app.log</c>).
/// The previous run's file is kept as <c>app.log.1</c>. Logging never throws.
/// </summary>
public static class Log
{
    private static readonly Lock Gate = new();
    private static string? _path;

    public static void Start(string directory)
    {
        try
        {
            Directory.CreateDirectory(directory);
            var path = Path.Combine(directory, "app.log");
            if (File.Exists(path))
            {
                File.Move(path, path + ".1", overwrite: true);
            }

            _path = path;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            _path = null;
        }
    }

    public static void Info(string message) => Write("INFO", message);

    public static void Warn(string message) => Write("WARN", message);

    public static void Error(string message, Exception? exception = null) =>
        Write("ERROR", exception is null ? message : $"{message}: {exception}");

    private static void Write(string level, string message)
    {
        if (_path is null)
        {
            return;
        }

        try
        {
            lock (Gate)
            {
                File.AppendAllText(_path, $"{DateTime.UtcNow:O} {level} {message}{Environment.NewLine}");
            }
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            // The log is best effort.
        }
    }
}
