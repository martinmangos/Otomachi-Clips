using Microsoft.UI.Dispatching;
using OtomachiClips.App.ViewModels;
using OtomachiClips.Core;
using OtomachiClips.Core.Notifications;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Settings;
using OtomachiClips.Core.Upload;
using Windows.ApplicationModel.DataTransfer;

namespace OtomachiClips.App.Services;

public sealed class Uploads(AppPaths paths, ClipStore clips, Notifier notifier, DispatcherQueue dispatcher) : IDisposable
{
    public MediaHostClient Client { get; } = new();

    /// <summary>Throws with a message for the user if the clipboard is not available.</summary>
    public static void Copy(string text)
    {
        var package = new DataPackage();
        package.SetText(text);
        Clipboard.SetContent(package);
        Clipboard.Flush(); // keep it after the app exits
    }

    /// <summary>Uploads a library clip (or reuses its link) and copies the link.</summary>
    public async Task<string> ShareAsync(ClipItem clip)
    {
        var prefs = UiPrefs.Load(paths.UiPrefsPath);
        var file = clip.File ?? throw new UploadException("No se encontró el archivo del clip.");
        var existing = UploadInfo.Read(file)?.Url;
        if (existing is null)
        {
            if (!prefs.UploadConfigured)
            {
                throw new UploadException("Falta el servidor o la clave: complétalos en Ajustes > Compartir.");
            }

            clip.UploadPercent = 0;
            clip.IsUploading = true;
            try
            {
                var info = await Client.UploadAsync(
                    prefs.UploadHost,
                    prefs.UploadApiKey,
                    file,
                    percent => dispatcher.TryEnqueue(() => clip.UploadPercent = percent));
                existing = info.Url;
            }
            finally
            {
                clip.IsUploading = false;
            }
        }

        clip.UploadUrl = existing;
        TryCopy(existing);
        return existing;
    }

    /// <summary>"Upload automatically": runs after the engine reports a saved clip.</summary>
    public async Task AutoUploadAsync(string enginePath)
    {
        var prefs = UiPrefs.Load(paths.UiPrefsPath);
        if (!prefs.UploadAuto || !prefs.UploadConfigured)
        {
            return;
        }

        var path = Path.IsPathRooted(enginePath)
            ? enginePath
            : Path.Combine(Path.GetDirectoryName(paths.DatabasePath)!, enginePath);
        try
        {
            await Task.Delay(TimeSpan.FromSeconds(1.5)); // let "Clip guardado" be seen first
            notifier.Silent(new Notice(NoticeKind.Busy, "Subiendo…", "Preparando…"));
            var info = await Client.UploadAsync(
                prefs.UploadHost,
                prefs.UploadApiKey,
                path,
                percent => dispatcher.TryEnqueue(() =>
                {
                    // 100 % is replaced by the result notice right after.
                    if (percent < 100)
                    {
                        notifier.Silent(new Notice(NoticeKind.Busy, "Subiendo…", $"{percent} %"));
                    }
                }));
            TryCopy(info.Url);
            // Through the dispatcher so it lands after any progress still queued.
            dispatcher.TryEnqueue(() => notifier.Silent(
                new Notice(NoticeKind.Ok, "Enlace copiado", info.Url.Replace("https://", "", StringComparison.Ordinal))));
            await clips.RefreshAsync();
        }
        catch (UploadException e)
        {
            Log.Warn($"subida automática: {e.Message}");
            dispatcher.TryEnqueue(() => notifier.Silent(new Notice(NoticeKind.Error, "No se pudo subir", e.Message)));
        }
        catch (Exception e)
        {
            Log.Error("subida automática", e);
            dispatcher.TryEnqueue(() => notifier.Silent(new Notice(NoticeKind.Error, "No se pudo subir", e.Message)));
        }
    }

    public void Dispose() => Client.Dispose();

    private static void TryCopy(string text)
    {
        try
        {
            Copy(text);
        }
        catch (Exception e)
        {
            Log.Warn($"no se pudo copiar al portapapeles: {e.Message}");
        }
    }
}
