using System.Globalization;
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

/// <summary>JSON body of <c>POST /api/v1/uploads</c>.</summary>
internal sealed record UploadCreateRequest(string Name, long Size);

/// <summary>201 response of <c>POST /api/v1/uploads</c>.</summary>
internal sealed record UploadSession(string UploadId, long ChunkSize, long Offset);

/// <summary>200 response of a PATCH; a 409 also carries the real offset in this shape.</summary>
internal sealed record UploadOffset(long Offset);

/// <summary>200 response of <c>GET /api/v1/uploads/{id}</c>.</summary>
internal sealed record UploadStatus(long Offset, long Size);

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase, WriteIndented = true)]
[JsonSerializable(typeof(UploadInfo))]
[JsonSerializable(typeof(MeResponse))]
[JsonSerializable(typeof(UploadResponse))]
[JsonSerializable(typeof(UploadCreateRequest))]
[JsonSerializable(typeof(UploadSession))]
[JsonSerializable(typeof(UploadOffset))]
[JsonSerializable(typeof(UploadStatus))]
internal sealed partial class UploadJson : JsonSerializerContext;

/// <summary>Uploads clips to the user's self-hosted Media Host. One upload at a time.</summary>
public sealed class MediaHostClient : IDisposable
{
    private const string UserAgent = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) OtomachiClips";
    private const string NetworkError = "Fallo de red al subir";
    /// <summary>The proxy allows 100 MB per request; keep a margin for multipart overhead.</summary>
    internal const long SingleRequestMax = 90L * 1024 * 1024;
    private static readonly TimeSpan MeTimeout = TimeSpan.FromSeconds(15);
    private static readonly TimeSpan UploadTimeout = TimeSpan.FromHours(1);
    private static readonly TimeSpan ChunkTimeout = TimeSpan.FromMinutes(10);
    private static readonly TimeSpan StatusTimeout = TimeSpan.FromSeconds(30);

    private readonly HttpClient _http;
    private readonly SemaphoreSlim _queue = new(1, 1);
    private (string Host, string Key, string Base)? _linkBase;

    /// <summary>Tests lower this so chunking can be exercised with a tiny file.</summary>
    internal long SingleRequestLimit { get; set; } = SingleRequestMax;

    public MediaHostClient()
    {
        // Redirects are off so the API key is never forwarded to another server.
        var handler = new SocketsHttpHandler { ConnectTimeout = TimeSpan.FromSeconds(15), AllowAutoRedirect = false };
        _http = new HttpClient(handler) { Timeout = Timeout.InfiniteTimeSpan };
        _http.DefaultRequestHeaders.TryAddWithoutValidation("User-Agent", UserAgent);
    }

    /// <summary>Test hook: no sockets, no redirects to exercise.</summary>
    internal MediaHostClient(HttpMessageHandler handler)
    {
        _http = new HttpClient(handler) { Timeout = Timeout.InfiniteTimeSpan };
        _http.DefaultRequestHeaders.TryAddWithoutValidation("User-Agent", UserAgent);
    }

    public static string NormalizeHost(string host)
    {
        var trimmed = host.Trim().TrimEnd('/');
        return trimmed.StartsWith("https://", StringComparison.Ordinal) || trimmed.StartsWith("http://", StringComparison.Ordinal)
            ? trimmed
            : throw new UploadException("El host debe empezar por https://");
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
    /// <param name="progress">Receives whole percentages of the whole file as bytes leave.</param>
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
                if (file.Length <= SingleRequestLimit)
                {
                    // Small clips keep the original single multipart POST, byte for byte.
                    var lastPercent = -1;
                    void ReportSingle(long sent)
                    {
                        var percent = file.Length == 0 ? 0 : (int)Math.Min(sent * 100 / file.Length, 100);
                        if (percent > lastPercent)
                        {
                            lastPercent = percent;
                            progress?.Invoke(percent);
                        }
                    }

                    for (var attempt = 0; ; attempt++)
                    {
                        file.Position = 0;
                        using var part = new ProgressContent(file, ReportSingle);
                        part.Headers.ContentType = new MediaTypeHeaderValue("video/mp4");
                        using var form = new MultipartFormDataContent { { part, "file", Path.GetFileName(clip) } };
                        using var request = Authorized(HttpMethod.Post, $"{host}/api/v1/upload", key);
                        request.Content = form;
                        try
                        {
                            body = await SendAsync(request, UploadTimeout, UploadJson.Default.UploadResponse, NetworkError, cancel)
                                .ConfigureAwait(false);
                            break;
                        }
                        catch (UploadException e) when (attempt < 2 && e.InnerException is HttpRequestException or IOException)
                        {
                            // Connection cut mid-body: 4xx and timeouts carry no such inner exception.
                            Log.Warn($"subida: reintento {attempt + 1}/2 tras {e.Message}");
                            await Task.Delay(attempt == 0 ? TimeSpan.FromSeconds(1) : TimeSpan.FromSeconds(3), cancel).ConfigureAwait(false);
                        }
                    }
                }
                else
                {
                    body = await UploadChunkedAsync(host, key, clip, file, progress, cancel).ConfigureAwait(false);
                }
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
            throw new UploadException($"{networkError}: {Describe(e)}", e);
        }
    }

    /// <summary>Message plus the innermost cause, which is what tells a reset from a read error.</summary>
    private static string Describe(Exception e)
    {
        var root = e.GetBaseException();
        return ReferenceEquals(root, e) ? e.Message : $"{e.Message} ({root.Message})";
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

    /// <summary>Resumable upload for clips above the proxy's per-request limit.</summary>
    private async Task<UploadResponse> UploadChunkedAsync(
        string host,
        string key,
        string clip,
        FileStream file,
        Action<int>? progress,
        CancellationToken cancel)
    {
        var total = file.Length;
        var name = Path.GetFileName(clip);
        var uploadId = "";
        var reported = -1;

        void Report(long sent)
        {
            if (progress is null)
            {
                return;
            }

            var percent = total == 0 ? 100 : (int)Math.Min(sent * 100 / total, 100);
            // A resync after a 409 can move backwards; the UI must never see that.
            if (percent > reported)
            {
                reported = percent;
                progress(percent);
            }
        }

        try
        {
            var session = await CreateSessionAsync(host, key, name, total, cancel).ConfigureAwait(false);
            uploadId = session.UploadId;
            if (session.ChunkSize is <= 0 or > int.MaxValue)
            {
                throw new UploadException("El servidor devolvió un tamaño de trozo no válido");
            }

            // At most one chunk in memory at any time.
            var buffer = new byte[(int)session.ChunkSize];
            var offset = session.Offset < 0 || session.Offset > total ? 0 : session.Offset;
            var restarted = false;

            while (offset < total)
            {
                var ready = await ReadChunkAsync(file, offset, buffer, ChunkLength(total, offset, buffer.Length), cancel).ConfigureAwait(false);
                var failures = 0;
                var mismatches = 0;
                var needRestart = false;
                while (true)
                {
                    cancel.ThrowIfCancellationRequested();
                    if (failures >= 3)
                    {
                        throw new UploadException($"{NetworkError}: se agotaron los reintentos");
                    }

                    if (failures > 0)
                    {
                        await Task.Delay(failures == 1 ? TimeSpan.FromSeconds(1) : TimeSpan.FromSeconds(3), cancel).ConfigureAwait(false);
                    }

                    var (status, text, serverOffset) = await SendChunkAsync(
                        host, key, uploadId, offset, buffer, ready, sent => Report(offset + sent), cancel).ConfigureAwait(false);
                    if (status == HttpStatusCode.OK && serverOffset >= 0)
                    {
                        if (serverOffset <= offset || serverOffset > total)
                        {
                            throw new UploadException("El servidor devolvió un offset no válido");
                        }

                        offset = serverOffset;
                        break;
                    }

                    if (status == HttpStatusCode.Conflict && serverOffset >= 0)
                    {
                        // The server kept only part of the chunk: seek to its real
                        // offset and send the rest again, without a retry delay.
                        if (++mismatches >= 3)
                        {
                            throw new UploadException("El servidor no acepta el offset del trozo");
                        }

                        offset = Math.Clamp(serverOffset, 0, total);
                        if (offset >= total)
                        {
                            // The server has everything; only the response was lost.
                            break;
                        }

                        file.Position = offset;
                        ready = await ReadChunkAsync(file, offset, buffer, ChunkLength(total, offset, buffer.Length), cancel).ConfigureAwait(false);
                        continue;
                    }

                    if (status == HttpStatusCode.NotFound)
                    {
                        if (restarted)
                        {
                            throw new UploadException("La sesión de subida se perdió dos veces");
                        }

                        restarted = true;
                        session = await CreateSessionAsync(host, key, name, total, cancel).ConfigureAwait(false);
                        uploadId = session.UploadId;
                        offset = 0;
                        needRestart = true;
                        break;
                    }

                    if (status == (HttpStatusCode)0 || (int)status >= 500)
                    {
                        failures++;
                        var current = await GetSessionAsync(host, key, uploadId).ConfigureAwait(false);
                        if (current.Lost)
                        {
                            if (restarted)
                            {
                                throw new UploadException("La sesión de subida se perdió dos veces");
                            }

                            restarted = true;
                            session = await CreateSessionAsync(host, key, name, total, cancel).ConfigureAwait(false);
                            uploadId = session.UploadId;
                            offset = 0;
                            needRestart = true;
                            break;
                        }

                        // A lost response may still have been written: resync from
                        // the server's offset before the next attempt.
                        if (current.Offset >= 0)
                        {
                            offset = Math.Min(current.Offset, total);
                            if (offset >= total)
                            {
                                break;
                            }

                            file.Position = offset;
                            ready = await ReadChunkAsync(file, offset, buffer, ChunkLength(total, offset, buffer.Length), cancel).ConfigureAwait(false);
                        }

                        continue;
                    }

                    throw new UploadException(ApiError(status, text));
                }

                if (needRestart)
                {
                    continue;
                }
            }

            using var complete = Authorized(HttpMethod.Post, $"{host}/api/v1/uploads/{uploadId}/complete", key);
            var body = await SendAsync(
                complete, ChunkTimeout, UploadJson.Default.UploadResponse, "Fallo de red al completar la subida", cancel).ConfigureAwait(false);
            Report(total);
            return body;
        }
        catch (Exception e) when (e is OperationCanceledException or UploadException)
        {
            // Best effort: never hide the original failure behind a cleanup error.
            await AbortAsync(host, key, uploadId).ConfigureAwait(false);
            if (e is OperationCanceledException)
            {
                throw new UploadException($"{NetworkError}: cancelado", e);
            }

            throw;
        }
    }

    private static int ChunkLength(long total, long offset, int bufferLength) =>
        (int)Math.Min(bufferLength, total - offset);

    private static async Task<int> ReadChunkAsync(FileStream file, long offset, byte[] buffer, int count, CancellationToken cancel)
    {
        file.Position = offset;
        var read = 0;
        while (read < count)
        {
            var n = await file.ReadAsync(buffer.AsMemory(read, count - read), cancel).ConfigureAwait(false);
            if (n == 0)
            {
                break;
            }

            read += n;
        }

        if (read == 0)
        {
            throw new UploadException($"{NetworkError}: el clip cambió durante la subida");
        }

        return read;
    }

    private async Task<UploadSession> CreateSessionAsync(string host, string key, string name, long size, CancellationToken cancel)
    {
        var json = JsonSerializer.SerializeToUtf8Bytes(new UploadCreateRequest(name, size), UploadJson.Default.UploadCreateRequest);
        using var timeout = new CancellationTokenSource(StatusTimeout);
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(cancel, timeout.Token);
        using var request = Authorized(HttpMethod.Post, $"{host}/api/v1/uploads", key);
        request.Content = new ByteArrayContent(json);
        request.Content.Headers.ContentType = new MediaTypeHeaderValue("application/json");
        try
        {
            using var response = await _http.SendAsync(request, linked.Token).ConfigureAwait(false);
            var text = await response.Content.ReadAsStringAsync(linked.Token).ConfigureAwait(false);
            if (response.StatusCode == HttpStatusCode.NotFound)
            {
                throw new UploadException("El servidor no admite archivos de más de 90 MB; actualízalo");
            }

            if (!response.IsSuccessStatusCode)
            {
                throw new UploadException(ApiError(response.StatusCode, text));
            }

            return JsonSerializer.Deserialize(text, UploadJson.Default.UploadSession)
                ?? throw new UploadException("Respuesta vacía del servidor");
        }
        catch (JsonException e)
        {
            throw new UploadException($"Respuesta del servidor no válida: {e.Message}", e);
        }
        catch (Exception e) when (e is HttpRequestException or IOException or UriFormatException or InvalidOperationException
            || (e is OperationCanceledException && !cancel.IsCancellationRequested))
        {
            throw new UploadException($"{NetworkError}: {e.Message}", e);
        }
    }

    /// <summary>One PATCH. Network trouble and per-request timeouts become a retryable status.</summary>
    private async Task<(HttpStatusCode Status, string Text, long Offset)> SendChunkAsync(
        string host,
        string key,
        string uploadId,
        long offset,
        byte[] buffer,
        int count,
        Action<long> report,
        CancellationToken cancel)
    {
        using var timeout = new CancellationTokenSource(ChunkTimeout);
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(cancel, timeout.Token);
        try
        {
            using var content = new ProgressContent(new MemoryStream(buffer, 0, count, writable: false), report);
            content.Headers.ContentType = new MediaTypeHeaderValue("application/offset+octet-stream");
            using var request = Authorized(HttpMethod.Patch, $"{host}/api/v1/uploads/{uploadId}", key);
            request.Headers.TryAddWithoutValidation("Upload-Offset", offset.ToString(CultureInfo.InvariantCulture));
            request.Content = content;
            using var response = await _http.SendAsync(request, linked.Token).ConfigureAwait(false);
            var text = await response.Content.ReadAsStringAsync(linked.Token).ConfigureAwait(false);
            if (response.IsSuccessStatusCode || response.StatusCode == HttpStatusCode.Conflict)
            {
                var parsed = ParseOffset(text);
                if (parsed < 0 && response.IsSuccessStatusCode)
                {
                    throw new UploadException($"{NetworkError}: respuesta sin offset");
                }

                return (response.StatusCode, text, parsed);
            }

            return (response.StatusCode, text, -1);
        }
        catch (Exception e) when (e is HttpRequestException or IOException or UriFormatException or InvalidOperationException
            || (e is OperationCanceledException && !cancel.IsCancellationRequested))
        {
            return ((HttpStatusCode)0, e.Message, -1);
        }
    }

    /// <summary>True when the server says the session no longer exists.</summary>
    private async Task<(bool Lost, long Offset)> GetSessionAsync(string host, string key, string uploadId)
    {
        try
        {
            using var timeout = new CancellationTokenSource(StatusTimeout);
            using var request = Authorized(HttpMethod.Get, $"{host}/api/v1/uploads/{uploadId}", key);
            using var response = await _http.SendAsync(request, timeout.Token).ConfigureAwait(false);
            var text = await response.Content.ReadAsStringAsync(timeout.Token).ConfigureAwait(false);
            if (response.StatusCode == HttpStatusCode.NotFound)
            {
                return (true, -1);
            }

            return response.IsSuccessStatusCode ? (false, ParseOffset(text)) : (false, -1);
        }
        catch (Exception e) when (e is HttpRequestException or IOException or UriFormatException or InvalidOperationException or OperationCanceledException)
        {
            return (false, -1);
        }
    }

    private static long ParseOffset(string text)
    {
        try
        {
            using var document = JsonDocument.Parse(text);
            return document.RootElement.ValueKind == JsonValueKind.Object
                && document.RootElement.TryGetProperty("offset", out var value)
                && value.TryGetInt64(out var offset)
                ? offset
                : -1;
        }
        catch (JsonException)
        {
            return -1;
        }
    }

    private async Task AbortAsync(string host, string key, string uploadId)
    {
        if (string.IsNullOrEmpty(uploadId))
        {
            return;
        }

        try
        {
            // No caller cancellation here: a cancelled upload still needs its DELETE.
            using var timeout = new CancellationTokenSource(StatusTimeout);
            using var request = Authorized(HttpMethod.Delete, $"{host}/api/v1/uploads/{uploadId}", key);
            using var response = await _http.SendAsync(request, timeout.Token).ConfigureAwait(false);
        }
        catch (Exception)
        {
            // Best effort only.
        }
    }

    /// <summary>Streams bytes from disk and reports how many have left this request.</summary>
    private sealed class ProgressContent(Stream source, Action<long>? report) : HttpContent
    {
        protected override Task SerializeToStreamAsync(Stream stream, TransportContext? context) =>
            SerializeToStreamAsync(stream, context, CancellationToken.None);

        protected override async Task SerializeToStreamAsync(Stream stream, TransportContext? context, CancellationToken cancellationToken)
        {
            var buffer = new byte[256 * 1024];
            long sent = 0;
            while (true)
            {
                var read = await source.ReadAsync(buffer, cancellationToken).ConfigureAwait(false);
                if (read == 0)
                {
                    break;
                }

                await stream.WriteAsync(buffer.AsMemory(0, read), cancellationToken).ConfigureAwait(false);
                sent += read;
                report?.Invoke(sent);
            }
        }

        protected override bool TryComputeLength(out long length)
        {
            length = source.Length;
            return true;
        }
    }
}
