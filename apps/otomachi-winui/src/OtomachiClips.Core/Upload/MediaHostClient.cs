using System.Net;
using System.Reflection;
using Microsoft.Win32.SafeHandles;

namespace OtomachiClips.Core.Upload;

/// <summary>Uploads one clip at a time, sending each clip's chunks in parallel.</summary>
public sealed class MediaHostClient : IDisposable
{
    private static readonly TimeSpan UploadTimeout = TimeSpan.FromHours(1);
    internal static Uri ConfiguredOrigin { get; } = ReadConfiguredOrigin();

    private readonly HttpClient _http;
    private readonly SemaphoreSlim _queue = new(1, 1);
    private (string Key, string Base)? _linkBase;

    public MediaHostClient() : this(ConfiguredOrigin) { }

    internal MediaHostClient(Uri origin)
    {
        // Never redirect requests that carry the user's key.
        var handler = new SocketsHttpHandler { ConnectTimeout = UploadHttp.RequestTimeout, AllowAutoRedirect = false };
        _http = new HttpClient(handler) { BaseAddress = origin, Timeout = Timeout.InfiniteTimeSpan };
        _http.DefaultRequestHeaders.UserAgent.ParseAdd("Mozilla/5.0 (Windows NT 10.0; Win64; x64) OtomachiClips");
    }

    /// <summary>Uploads the clip and records its public link next to the file.</summary>
    public async Task<UploadInfo> UploadAsync(
        string key, string clip, Action<int>? progress = null, CancellationToken cancel = default)
    {
        if (string.IsNullOrWhiteSpace(key) || key.Contains('\r') || key.Contains('\n'))
        {
            throw new UploadException("La clave de acceso no es válida.");
        }

        await _queue.WaitAsync(cancel).ConfigureAwait(false);
        try
        {
            using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancel);
            deadline.CancelAfter(UploadTimeout);
            using var file = OpenClip(clip);
            var size = RandomAccess.GetLength(file);
            if (size <= 0)
            {
                throw new UploadException("El archivo del clip está vacío.");
            }

            var api = new UploadHttp(_http, key);
            var linkBase = await GetLinkBaseAsync(api, key, deadline.Token).ConfigureAwait(false);
            var tracker = new UploadProgress(size, progress);
            var result = await UploadFileAsync(api, Path.GetFileName(clip), file, size, tracker, deadline.Token)
                .ConfigureAwait(false);
            var info = SaveResult(clip, linkBase, result);
            tracker.Finish();
            return info;
        }
        catch (OperationCanceledException) when (!cancel.IsCancellationRequested)
        {
            throw new UploadException("Se agotó el tiempo de espera para subir el clip.");
        }
        finally
        {
            _queue.Release();
        }
    }

    private async Task<string> GetLinkBaseAsync(UploadHttp api, string key, CancellationToken cancel)
    {
        if (_linkBase is { } cached && cached.Key == key)
        {
            return cached.Base;
        }

        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancel);
        deadline.CancelAfter(UploadHttp.RequestTimeout);
        using var request = api.Request(HttpMethod.Get, "/api/v1/me");
        var me = await api.ReadAsync(request, UploadJson.Default.MeResponse, deadline.Token).ConfigureAwait(false);
        var linkBase = !string.IsNullOrEmpty(me.Subdomain) && !string.IsNullOrEmpty(me.SubdomainDomain)
            ? $"https://{me.Subdomain}.{me.SubdomainDomain}"
            : _http.BaseAddress!.GetLeftPart(UriPartial.Authority);
        _linkBase = (key, linkBase);
        return linkBase;
    }

    private static async Task<UploadResponse> UploadFileAsync(
        UploadHttp http, string name, SafeFileHandle file, long size, UploadProgress progress, CancellationToken cancel)
    {
        var restarted = false;
        while (true)
        {
            var session = await UploadSession.CreateAsync(http, name, file, size, cancel).ConfigureAwait(false);
            try
            {
                return await session.FinishAsync(progress, cancel).ConfigureAwait(false);
            }
            catch (UploadException e) when (e.StatusCode == HttpStatusCode.NotFound && !restarted)
            {
                restarted = true;
                progress.Restart();
            }
            catch
            {
                await session.DeleteAsync().ConfigureAwait(false);
                throw;
            }
        }
    }

    private UploadInfo SaveResult(string clip, string linkBase, UploadResponse result)
    {
        var info = new UploadInfo(
            linkBase + (result.Url ?? $"/{result.Id}"),
            result.Id,
            result.DeleteUrl?.Split('/')[^1] ?? "",
            _http.BaseAddress!.GetLeftPart(UriPartial.Authority),
            DateTimeOffset.UtcNow.ToUnixTimeSeconds());
        try
        {
            info.Write(clip);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            Log.Warn($"no se escribió el registro de subida: {e.Message}");
        }

        return info;
    }

    private static SafeFileHandle OpenClip(string clip)
    {
        try
        {
            return File.OpenHandle(clip, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete,
                FileOptions.Asynchronous);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            throw new UploadException($"No se pudo abrir el clip: {e.Message}", e);
        }
    }

    private static Uri ReadConfiguredOrigin()
    {
        var value = typeof(MediaHostClient).Assembly.GetCustomAttributes<AssemblyMetadataAttribute>()
            .FirstOrDefault(attribute => attribute.Key == "MediaHostBaseUrl")?.Value;
        return Uri.TryCreate(value, UriKind.Absolute, out var uri) && uri.Scheme == Uri.UriSchemeHttps
            && uri.AbsolutePath == "/" && uri.Query.Length == 0 && uri.Fragment.Length == 0 && uri.UserInfo.Length == 0
            ? uri
            : throw new InvalidOperationException("MediaHostBaseUrl debe ser un origen HTTPS.");
    }

    public void Dispose()
    {
        _http.Dispose();
        _queue.Dispose();
    }
}
