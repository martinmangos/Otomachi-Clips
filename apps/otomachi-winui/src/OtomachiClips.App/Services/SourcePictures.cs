using System.Diagnostics;
using System.Runtime.InteropServices.WindowsRuntime;
using Microsoft.UI.Xaml.Media.Imaging;
using OtomachiClips.Core;
using OtomachiClips.Core.Engine;
using Windows.Storage;
using Windows.Storage.FileProperties;
using Windows.Storage.Streams;

namespace OtomachiClips.App.Services;

/// <summary>
/// What a capture source looks like: the engine's preview of it, and the icon and name of its
/// program. Only the last two are cached; previews are of the moment.
/// </summary>
public sealed class SourcePictures(EngineClient client)
{
    private const uint IconSize = 32;
    private const int CacheLimit = 128;

    private readonly Dictionary<string, BitmapImage?> _icons = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, string?> _names = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>Null when the source cannot be pictured or the engine does not answer.</summary>
    public async Task<BitmapImage?> PreviewAsync(string sourceId, CancellationToken cancel = default)
    {
        try
        {
            var preview = await client.GetSourcePreviewAsync(sourceId, cancel);
            if (preview.JpegBase64 is not { Length: > 0 } text)
            {
                return null;
            }

            using var stream = new InMemoryRandomAccessStream();
            await stream.WriteAsync(Convert.FromBase64String(text).AsBuffer());
            stream.Seek(0);
            var image = new BitmapImage();
            await image.SetSourceAsync(stream);
            return cancel.IsCancellationRequested ? null : image;
        }
        catch (OperationCanceledException) when (cancel.IsCancellationRequested)
        {
            return null;
        }
        catch (Exception e) when (e is EngineException or FormatException or System.Runtime.InteropServices.COMException)
        {
            return null;
        }
    }

    public void TrimCache()
    {
        _icons.Clear();
        _names.Clear();
    }

    public async Task<BitmapImage?> IconAsync(string? executable)
    {
        if (executable is null)
        {
            return null;
        }

        if (_icons.TryGetValue(executable, out var cached))
        {
            return cached;
        }

        BitmapImage? icon = null;
        try
        {
            var file = await StorageFile.GetFileFromPathAsync(executable);
            using var thumbnail = await file.GetThumbnailAsync(ThumbnailMode.SingleItem, IconSize, ThumbnailOptions.ResizeThumbnail);
            if (thumbnail is not null)
            {
                icon = new BitmapImage { DecodePixelWidth = (int)IconSize };
                await icon.SetSourceAsync(thumbnail);
            }
        }
        catch (Exception e)
        {
            // A program Windows will not let us read keeps the generic glyph.
            Log.Warn($"sin icono para un programa: {e.Message}");
        }

        Cache(_icons, executable, icon);
        return icon;
    }

    /// <summary>The program's own display name ("Visual Studio Code"), when its file says it.</summary>
    public string? AppName(CaptureSource source)
    {
        if (source.AppPath is not { } path)
        {
            return null;
        }

        if (!_names.TryGetValue(path, out var name))
        {
            try
            {
                var description = FileVersionInfo.GetVersionInfo(path).FileDescription?.Trim();
                name = string.IsNullOrEmpty(description) ? null : description;
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException or ArgumentException)
            {
                name = null;
            }

            Cache(_names, path, name);
        }

        return name;
    }

    private static void Cache<T>(Dictionary<string, T> entries, string key, T value)
    {
        if (entries.Count >= CacheLimit && !entries.ContainsKey(key))
        {
            entries.Remove(entries.Keys.First());
        }

        entries[key] = value;
    }
}
