using System.Net;
using System.Net.Http.Headers;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace OtomachiClips.Core.Upload;

/// <summary>Sidecar <c>&lt;stem&gt;.upload.json</c> next to an uploaded clip (ADR-028).</summary>
public sealed record UploadInfo(string Url, string Id, string DeleteToken, string Host, long UploadedAt)
{
    public static string SidecarPath(string clip) => Path.ChangeExtension(clip, "upload.json");

    public static UploadInfo? Read(string clip)
    {
        try
        {
            var info = JsonSerializer.Deserialize(File.ReadAllBytes(SidecarPath(clip)), UploadJson.Default.UploadInfo);
            return string.IsNullOrEmpty(info?.Url) ? null : info;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or JsonException)
        {
            return null;
        }
    }

    public void Write(string clip) =>
        File.WriteAllText(SidecarPath(clip), JsonSerializer.Serialize(this, UploadJson.Default.UploadInfo));

    /// <summary>Removes the local record; the remote file stays.</summary>
    public static void Remove(string clip)
    {
        try
        {
            File.Delete(SidecarPath(clip));
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            Log.Warn($"no se pudo borrar el registro de subida: {e.Message}");
        }
    }
}

public sealed class UploadException(string message, Exception? inner = null) : Exception(message, inner);

internal sealed record MeResponse(string Username, string? Subdomain, string? SubdomainDomain);

internal sealed record UploadResponse(
    string Id,
    string? Url,
    [property: JsonPropertyName("delete_url")] string? DeleteUrl);

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase, WriteIndented = true)]
[JsonSerializable(typeof(UploadInfo))]
[JsonSerializable(typeof(MeResponse))]
[JsonSerializable(typeof(UploadResponse))]
internal sealed partial class UploadJson : JsonSerializerContext;

/// <summary>Uploads clips to the user's self-hosted Media Host. One upload at a time.</summary>
public sealed class MediaHostClient : IDisposable
{
    private const string UserAgent = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) OtomachiClips";
    private static readonly TimeSpan MeTimeout = TimeSpan.FromSeconds(15);
    private static readonly TimeSpan UploadTimeout = TimeSpan.FromHours(1);

    private readonly HttpClient _http;
    private readonly SemaphoreSlim _queue = new(1, 1);
    private (string Host, string Key, string Base)? _linkBase;

    public MediaHostClient()
    {
        // Redirects are off so the API key is never forwarded to another server.
        var handler = new SocketsHttpHandler { ConnectTimeout = TimeSpan.FromSeconds(15), AllowAutoRedirect = false };
        _http = new HttpClient(handler) { Timeout = Timeout.InfiniteTimeSpan };
        _http.DefaultRequestHeaders.TryAddWithoutValidation("User-Agent", UserAgent);
    }

    public static string NormalizeHost(string host)
    {
        var trimmed = host.Trim().TrimEnd('/');
        return trimmed.StartsWith("https://", StringComparison.Ordinal) || trimmed.StartsWith("http://", StringComparison.Ordinal)
            ? trimmed
            : throw new UploadException("La dirección del servidor debe empezar por https://");
    }

    /// <summary>"Probar conexión": returns <c>user · link base</c>.</summary>
    public async Task<string> TestConnectionAsync(string host, string key)
    {
        host = NormalizeHost(host);
        var me = await FetchMeAsync(host, key).ConfigureAwait(false);
        var linkBase = LinkBase(host, me);
        _linkBase = (host, key, linkBase);
        return $"{me.Username} · {linkBase}";
    }

    /// <summary>Uploads <paramref name="clip"/>, queued behind other uploads, and writes its sidecar.</summary>
    /// <param name="progress">Receives whole percentages as bytes leave.</param>
    public async Task<UploadInfo> UploadAsync(string host, string key, string clip, Action<int>? progress = null, CancellationToken cancel = default)
    {
        host = NormalizeHost(host);
        await _queue.WaitAsync(cancel).ConfigureAwait(false);
        try
        {
            var linkBase = _linkBase is { } cached && cached.Host == host && cached.Key == key
                ? cached.Base
                : LinkBase(host, await FetchMeAsync(host, key).ConfigureAwait(false));
            _linkBase = (host, key, linkBase);

            FileStream file;
            try
            {
                file = new FileStream(clip, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete, 1, useAsync: true);
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
                throw new UploadException($"No se pudo abrir el clip: {e.Message}", e);
            }

            UploadResponse body;
            await using (file.ConfigureAwait(false))
            {
                using var part = new ProgressContent(file, progress);
                part.Headers.ContentType = new MediaTypeHeaderValue("video/mp4");
                using var form = new MultipartFormDataContent { { part, "file", Path.GetFileName(clip) } };
                using var request = Authorized(HttpMethod.Post, $"{host}/api/v1/upload", key);
                request.Content = form;
                body = await SendAsync(request, UploadTimeout, UploadJson.Default.UploadResponse, "Fallo de red al subir", cancel)
                    .ConfigureAwait(false);
            }

            var info = new UploadInfo(
                linkBase + (body.Url ?? $"/{body.Id}"),
                body.Id,
                body.DeleteUrl?.Split('/')[^1] ?? "",
                host,
                DateTimeOffset.UtcNow.ToUnixTimeSeconds());
            try
            {
                info.Write(clip);
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
                // The file is already online: this must not turn into "upload failed".
                Log.Warn($"no se escribió el registro de subida: {e.Message}");
            }

            return info;
        }
        finally
        {
            _queue.Release();
        }
    }

    public void Dispose()
    {
        _http.Dispose();
        _queue.Dispose();
    }

    private static string LinkBase(string host, MeResponse me) =>
        !string.IsNullOrEmpty(me.Subdomain) && me.SubdomainDomain is not null
            ? $"https://{me.Subdomain}.{me.SubdomainDomain}"
            : host;

    private static HttpRequestMessage Authorized(HttpMethod method, string url, string key)
    {
        var request = new HttpRequestMessage(method, url);
        if (!request.Headers.TryAddWithoutValidation("X-API-Key", key))
        {
            request.Dispose();
            throw new UploadException("La clave de API no es válida.");
        }

        return request;
    }

    private async Task<MeResponse> FetchMeAsync(string host, string key)
    {
        using var request = Authorized(HttpMethod.Get, $"{host}/api/v1/me", key);
        return await SendAsync(request, MeTimeout, UploadJson.Default.MeResponse, "No se pudo conectar", default).ConfigureAwait(false);
    }

    private async Task<T> SendAsync<T>(
        HttpRequestMessage request,
        TimeSpan timeout,
        System.Text.Json.Serialization.Metadata.JsonTypeInfo<T> typeInfo,
        string networkError,
        CancellationToken cancel)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancel);
        deadline.CancelAfter(timeout);
        try
        {
            using var response = await _http.SendAsync(request, deadline.Token).ConfigureAwait(false);
            var text = await response.Content.ReadAsStringAsync(deadline.Token).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode)
            {
                throw new UploadException(ApiError(response.StatusCode, text));
            }

            return JsonSerializer.Deserialize(text, typeInfo) ?? throw new UploadException("Respuesta vacía del servidor");
        }
        catch (JsonException e)
        {
            throw new UploadException($"Respuesta del servidor no válida: {e.Message}", e);
        }
        catch (Exception e) when (e is HttpRequestException or IOException or UriFormatException or InvalidOperationException
            || (e is OperationCanceledException && !cancel.IsCancellationRequested))
        {
            throw new UploadException($"{networkError}: {e.Message}", e);
        }
    }

    /// <summary>The API's own error text when there is one, else a hint from the status.</summary>
    internal static string ApiError(HttpStatusCode status, string body)
    {
        try
        {
            using var document = JsonDocument.Parse(body);
            foreach (var name in (string[])["error", "message"])
            {
                if (document.RootElement.ValueKind == JsonValueKind.Object
                    && document.RootElement.TryGetProperty(name, out var value)
                    && value.ValueKind == JsonValueKind.String)
                {
                    return value.GetString()!;
                }
            }
        }
        catch (JsonException)
        {
            // Not JSON: fall back to the status.
        }

        return (int)status switch
        {
            413 => "El archivo supera el tamaño máximo del servidor",
            429 => "Demasiadas subidas, espera un momento",
            var code => $"Respuesta inesperada del servidor (HTTP {code})",
        };
    }

    /// <summary>Streams the file from disk and reports how much has been sent.</summary>
    private sealed class ProgressContent(Stream source, Action<int>? progress) : HttpContent
    {
        protected override Task SerializeToStreamAsync(Stream stream, TransportContext? context) =>
            SerializeToStreamAsync(stream, context, CancellationToken.None);

        protected override async Task SerializeToStreamAsync(Stream stream, TransportContext? context, CancellationToken cancellationToken)
        {
            var buffer = new byte[256 * 1024];
            long sent = 0;
            var last = 0;
            int read;
            while ((read = await source.ReadAsync(buffer, cancellationToken).ConfigureAwait(false)) > 0)
            {
                await stream.WriteAsync(buffer.AsMemory(0, read), cancellationToken).ConfigureAwait(false);
                sent += read;
                var percent = source.Length == 0 ? 0 : (int)Math.Min(sent * 100 / source.Length, 100);
                if (percent != last)
                {
                    last = percent;
                    progress?.Invoke(percent);
                }
            }
        }

        protected override bool TryComputeLength(out long length)
        {
            length = source.Length;
            return true;
        }
    }
}
