using System.Diagnostics;
using OtomachiClips.Core.Engine;

namespace OtomachiClips.Core.Platform;

/// <summary>
/// Starts <c>otomachi-engine.exe</c> from the app's folder when the pipe does not answer. The engine
/// is not tied to the app: closing the app keeps the replay running.
/// </summary>
public static class EngineLauncher
{
    public const string ExecutableName = "otomachi-engine.exe";

    public static string? Find(string appDirectory)
    {
        var path = Path.Combine(appDirectory, ExecutableName);
        return File.Exists(path) ? path : null;
    }

    /// <summary>Failures are logged and never stop the app: the UI already shows "offline".</summary>
    public static async Task EnsureRunningAsync(EngineClient client, string appDirectory)
    {
        try
        {
            await client.GetStatusAsync().ConfigureAwait(false);
            return;
        }
        catch (EngineOfflineException)
        {
            // Not running yet.
        }
        catch (EngineException)
        {
            return; // it answered
        }

        if (Find(appDirectory) is not { } engine)
        {
            Log.Warn($"no se encontró {ExecutableName} en {appDirectory}");
            return;
        }

        try
        {
            var start = new ProcessStartInfo(engine)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                WorkingDirectory = appDirectory,
            };
            start.ArgumentList.Add("--pipe");
            start.ArgumentList.Add(client.PipeName);
            using var process = Process.Start(start);
            Log.Info($"motor iniciado (pid {process?.Id})");
        }
        catch (Exception e) when (e is System.ComponentModel.Win32Exception or IOException)
        {
            Log.Error("no se pudo iniciar el motor", e);
        }
    }
}
