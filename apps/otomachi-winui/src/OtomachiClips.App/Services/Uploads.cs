using Microsoft.UI.Dispatching;
using OtomachiClips.App.ViewModels;
using OtomachiClips.Core;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Settings;
using OtomachiClips.Core.Upload;
using Windows.ApplicationModel.DataTransfer;

namespace OtomachiClips.App.Services;

public sealed class Uploads(AppPaths paths, DispatcherQueue dispatcher) : IDisposable
{
    private readonly MediaHostClient _client = new();
    private readonly Dictionary<ClipItem, CancellationTokenSource> _active = [];

    /// <summary>Throws with a message for the user if the clipboard is not available.</summary>
    public static void Copy(string text)
    {
        var package = new DataPackage();
        package.SetText(text);
        Clipboard.SetContent(package);
        Clipboard.Flush(); // keep it after the app exits
    }

    public bool TryCancel(ClipItem clip)
    {
        if (!_active.TryGetValue(clip, out var operation))
        {
            return false;
        }

        operation.Cancel();
        return true;
    }

    /// <summary>Uploads a library clip (or reuses its link) and copies the link.</summary>
    public async Task<string> ShareAsync(ClipItem clip)
    {
        var file = clip.File ?? throw new UploadException("No se encontró el archivo del clip.");
        var link = UploadInfo.Read(file)?.Url ?? await UploadAsync(clip, file);
        clip.UploadUrl = link;
        TryCopy(link);
        return link;
    }

    private async Task<string> UploadAsync(ClipItem clip, string file)
    {
        var prefs = UiPrefs.Load(paths.UiPrefsPath);
        if (!prefs.UploadConfigured)
        {
            throw new UploadException("Agrega tu clave de acceso en Ajustes > Compartir.");
        }

        using var operation = new CancellationTokenSource();
        _active.Add(clip, operation);
        clip.UploadPercent = 0;
        clip.IsUploading = true;
        try
        {
            var info = await _client.UploadAsync(
                prefs.UploadApiKey,
                file,
                percent => dispatcher.TryEnqueue(() => clip.UploadPercent = percent),
                operation.Token);
            return info.Url;
        }
        finally
        {
            _active.Remove(clip);
            clip.IsUploading = false;
        }
    }

    public void Dispose() => _client.Dispose();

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
