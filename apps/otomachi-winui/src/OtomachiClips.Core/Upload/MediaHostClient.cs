using System.Buffers;
using System.Collections.Concurrent;
using System.Globalization;
using System.Net;
using System.Net.Http.Headers;
using System.Text.Json;
using System.Text.Json.Serialization;
using Microsoft.Win32.SafeHandles;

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

/// <summary>201 response of <c>POST /api/v1/uploads</c>; older servers omit <c>parallel</c>.</summary>
internal sealed record UploadSession(string UploadId, long ChunkSize, long Offset, int? Parallel = null);

/// <summary>200 response of a PATCH; a 409 also carries the real offset in this shape.</summary>
internal sealed record ChunkAck(long? Offset, long? Received);

/// <summary>200 response of <c>GET /api/v1/uploads/{id}</c>.</summary>
internal sealed record UploadStatus(long Offset, long Size, long Received, long[]? Missing);

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase, WriteIndented = true)]
[JsonSerializable(typeof(UploadInfo))]
[JsonSerializable(typeof(MeResponse))]
[JsonSerializable(typeof(UploadResponse))]
[JsonSerializable(typeof(UploadCreateRequest))]
[JsonSerializable(typeof(UploadSession))]
[JsonSerializable(typeof(ChunkAck))]
[JsonSerializable(typeof(UploadStatus))]
internal sealed partial class UploadJson : JsonSerializerContext;

/// <summary>Uploads clips to the user's self-hosted Media Host. One upload at a time.</summary>
public sealed class MediaHostClient : IDisposable
{
    private const string UserAgent = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) OtomachiClips";
    private const string NetworkError = "Fallo de red al subir";
    /// <summary>The proxy allows 100 MB per request; keep a margin for multipart overhead.</summary>
    internal const long SingleRequestMax = 90L * 1024 * 1024;
    /// <summary>256 KiB per worker, rented from the shared pool (never a 16 MiB chunk buffer).</summary>
    internal const int BufferSize = 256 * 1024;
    /// <summary>No connection cap below the pool the server advertises.</summary>
    internal const int MaxConnections = int.MaxValue;
    private static readonly TimeSpan MeTimeout = TimeSpan.FromSeconds(15);
    private static readonly TimeSpan UploadTimeout = TimeSpan.FromHours(1);
    private static readonly TimeSpan ChunkTimeout = TimeSpan.FromMinutes(10);
    private static readonly TimeSpan StatusTimeout = TimeSpan.FromSeconds(30);
    private static readonly TimeSpan RetryDelay1 = TimeSpan.FromSeconds(1);
    private static readonly TimeSpan RetryDelay2 = TimeSpan.FromSeconds(3);
    private static readonly TimeSpan InProgressDelay = TimeSpan.FromMilliseconds(500);

    private readonly HttpClient _http;
    private readonly SemaphoreSlim _queue = new(1, 1);
    private (string Host, string Key, string Base)? _linkBase;

    /// <summary>Tests lower this so chunking can be exercised with a tiny file.</summary>
    internal long SingleRequestLimit { get; set; } = SingleRequestMax;

    public MediaHostClient()
    {
        // Redirects are off so the API key is never forwarded to another server.
        // HTTP/1.1 stays exact: HTTP/2 would multiplex every chunk onto one connection.
        var handler = new SocketsHttpHandler
        {
            ConnectTimeout = TimeSpan.FromSeconds(15),
            AllowAutoRedirect = false,
            MaxConnectionsPerServer = MaxConnections,
        };
        _http = new HttpClient(handler)
        {
            Timeout = Timeout.InfiniteTimeSpan,
            DefaultRequestVersion = HttpVersion.Version11,
            DefaultVersionPolicy = HttpVersionPolicy.RequestVersionExact,
        };
        _http.DefaultRequestHeaders.TryAddWithoutValidation("User-Agent", UserAgent);
    }

    /// <summary>Test hook: no sockets, no redirects to exercise.</summary>
    internal MediaHostClient(HttpMessageHandler handler)
    {
        _http = new HttpClient(handler)
        {
            Timeout = Timeout.InfiniteTimeSpan,
            DefaultRequestVersion = HttpVersion.Version11,
            DefaultVersionPolicy = HttpVersionPolicy.RequestVersionExact,
        };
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

            long total;
            try
            {
                total = new FileInfo(clip).Length;
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
                throw new UploadException($"No se pudo abrir el clip: {e.Message}", e);
            }

            UploadResponse body = total <= SingleRequestLimit
                ? await UploadSingleAsync(host, key, clip, total, progress, cancel).ConfigureAwait(false)
                : await UploadChunkedAsync(host, key, clip, total, progress, cancel).ConfigureAwait(false);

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

    /// <summary>The original single multipart POST, byte for byte, for clips up to the proxy limit.</summary>
    private async Task<UploadResponse> UploadSingleAsync(
        string host, string key, string clip, long total, Action<int>? progress, CancellationToken cancel)
    {
        FileStream file;
        try
        {
            file = new FileStream(clip, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete, 1, useAsync: true);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            throw new UploadException($"No se pudo abrir el clip: {e.Message}", e);
        }

        await using (file.ConfigureAwait(false))
        {
            var lastPercent = -1;
            void ReportSingle(long sent)
            {
                var percent = total == 0 ? 0 : (int)Math.Min(sent * 100 / total, 100);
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
                    return await SendAsync(request, UploadTimeout, UploadJson.Default.UploadResponse, NetworkError, cancel)
                        .ConfigureAwait(false);
                }
                catch (UploadException e) when (attempt < 2 && e.InnerException is HttpRequestException or IOException)
                {
                    // Connection cut mid-body: 4xx and timeouts carry no such inner exception.
                    Log.Warn($"subida: reintento {attempt + 1}/2 tras {e.Message}");
                    await Task.Delay(attempt == 0 ? TimeSpan.FromSeconds(1) : TimeSpan.FromSeconds(3), cancel).ConfigureAwait(false);
                }
            }
        }
    }

    /// <summary>Resumable upload for clips above the proxy's per-request limit.</summary>
    private async Task<UploadResponse> UploadChunkedAsync(
        string host, string key, string clip, long total, Action<int>? progress, CancellationToken cancel)
    {
        SafeFileHandle handle;
        try
        {
            // Positional reads do not share a cursor: all workers use this one handle.
            handle = File.OpenHandle(clip, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete, FileOptions.Asynchronous);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            throw new UploadException($"No se pudo abrir el clip: {e.Message}", e);
        }

        using (handle)
        {
            var counter = new ProgressCounter(total, progress);
            var uploadId = "";
            try
            {
                var session = await CreateSessionAsync(host, key, Path.GetFileName(clip), total, cancel).ConfigureAwait(false);
                uploadId = session.UploadId;
                var chunkSize = session.ChunkSize;
                if (chunkSize is <= 0 or > int.MaxValue)
                {
                    throw new UploadException("El servidor devolvió un tamaño de trozo no válido");
                }

                var size = (int)chunkSize;
                uploadId = session.Parallel is > 1
                    ? await UploadParallelAsync(host, key, Path.GetFileName(clip), total, size, session, handle, counter, cancel).ConfigureAwait(false)
                    : await UploadSequentialAsync(host, key, Path.GetFileName(clip), total, size, session, handle, counter, cancel).ConfigureAwait(false);

                using var complete = Authorized(HttpMethod.Post, $"{host}/api/v1/uploads/{uploadId}/complete", key);
                var body = await SendAsync(
                    complete, ChunkTimeout, UploadJson.Default.UploadResponse, "Fallo de red al completar la subida", cancel).ConfigureAwait(false);
                counter.Finish();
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
    }

    /// <summary>Old servers: one chunk at a time, resuming from the server's contiguous offset.</summary>
    private async Task<string> UploadSequentialAsync(
        string host, string key, string name, long total, int chunkSize, UploadSession initial,
        SafeFileHandle handle, ProgressCounter counter, CancellationToken cancel)
    {
        var session = initial;
        var uploadId = session.UploadId;
        var restarted = false;
        var offset = StartOffset(session.Offset, total, chunkSize);
        var buffer = ArrayPool<byte>.Shared.Rent(BufferSize);
        try
        {
            while (offset < total)
            {
                cancel.ThrowIfCancellationRequested();
                var length = (int)Math.Min(chunkSize, total - offset);
                var result = await UploadOneChunkAsync(
                    host, key, uploadId, handle, offset, length, buffer, counter, cancel).ConfigureAwait(false);
                if (result.Restart)
                {
                    (uploadId, session, offset) = await RestartAsync(host, key, name, total, chunkSize, restarted, counter, cancel).ConfigureAwait(false);
                    restarted = true;
                    continue;
                }

                if (result.ServerOffset <= offset || result.ServerOffset > total)
                {
                    throw new UploadException("El servidor devolvió un offset no válido");
                }

                offset = result.ServerOffset;
            }

            return uploadId;
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(buffer);
        }
    }

    /// <summary>New servers: a queue of offsets drained by <c>parallel</c> workers.</summary>
    private async Task<string> UploadParallelAsync(
        string host, string key, string name, long total, int chunkSize, UploadSession initial,
        SafeFileHandle handle, ProgressCounter counter, CancellationToken cancel)
    {
        var session = initial;
        var uploadId = session.UploadId;
        var restarted = false;

        while (true)
        {
            using var run = CancellationTokenSource.CreateLinkedTokenSource(cancel);
            var queue = new ConcurrentQueue<long>();
            for (var offset = StartOffset(session.Offset, total, chunkSize); offset < total; offset += chunkSize)
            {
                queue.Enqueue(offset);
            }

            var workers = Math.Min(Math.Max(session.Parallel!.Value, 1), queue.Count);
            var tasks = new Task[workers];
            var buffers = new byte[workers][];
            UploadException? fatal = null;
            var restart = 0;
            try
            {
                for (var i = 0; i < workers; i++)
                {
                    buffers[i] = ArrayPool<byte>.Shared.Rent(BufferSize);
                    tasks[i] = Worker(buffers[i]);
                }

                await Task.WhenAll(tasks).ConfigureAwait(false);
            }
            finally
            {
                foreach (var buffer in buffers)
                {
                    if (buffer is not null)
                    {
                        ArrayPool<byte>.Shared.Return(buffer);
                    }
                }
            }

            if (fatal is not null)
            {
                throw fatal;
            }

            cancel.ThrowIfCancellationRequested();
            if (Volatile.Read(ref restart) == 0)
            {
                return uploadId;
            }

            if (restarted)
            {
                throw new UploadException("La sesión de subida se perdió dos veces");
            }

            restarted = true;
            session = await CreateSessionAsync(host, key, name, total, cancel).ConfigureAwait(false);
            uploadId = session.UploadId;
            counter.Reset();

            async Task Worker(byte[] buffer)
            {
                while (!run.IsCancellationRequested)
                {
                    if (!queue.TryDequeue(out var offset))
                    {
                        return;
                    }

                    var length = (int)Math.Min(chunkSize, total - offset);
                    try
                    {
                        var result = await UploadOneChunkAsync(
                            host, key, uploadId, handle, offset, length, buffer, counter, run.Token).ConfigureAwait(false);
                        if (result.Restart)
                        {
                            Interlocked.Exchange(ref restart, 1);
                            run.Cancel();
                            return;
                        }
                    }
                    catch (OperationCanceledException) when (run.IsCancellationRequested)
                    {
                        return;
                    }
                    catch (UploadException e)
                    {
                        Interlocked.CompareExchange(ref fatal, e, null);
                        run.Cancel();
                        return;
                    }
                }
            }
        }
    }

    /// <summary>Creates a fresh session after a 404; only one restart is allowed.</summary>
    private async Task<(string Id, UploadSession Session, long Offset)> RestartAsync(
        string host, string key, string name, long total, int chunkSize, bool restarted,
        ProgressCounter counter, CancellationToken cancel)
    {
        if (restarted)
        {
            throw new UploadException("La sesión de subida se perdió dos veces");
        }

        var session = await CreateSessionAsync(host, key, name, total, cancel).ConfigureAwait(false);
        counter.Reset();
        return (session.UploadId, session, StartOffset(session.Offset, total, chunkSize));
    }

    private static long StartOffset(long serverOffset, long total, int chunkSize) =>
        serverOffset < 0 || serverOffset > total || serverOffset % chunkSize != 0 ? 0 : serverOffset;

    /// <summary>
    /// Sends one chunk with its own retry budget. Progress counts bytes as they leave;
    /// a failed attempt gives back what it counted, while the published percentage never drops.
    /// </summary>
    private async Task<(bool Restart, long ServerOffset)> UploadOneChunkAsync(
        string host, string key, string uploadId, SafeFileHandle handle, long offset, int length,
        byte[] buffer, ProgressCounter counter, CancellationToken cancel)
    {
        var failures = 0;
        var conflicts = 0;
        long claimed = 0;

        void Report(long cumulative)
        {
            var delta = cumulative - claimed;
            if (delta > 0)
            {
                claimed += delta;
                counter.Add(delta);
            }
        }

        void Settle(bool done)
        {
            if (done)
            {
                if (claimed < length)
                {
                    counter.Add(length - claimed);
                    claimed = length;
                }
            }
            else if (claimed > 0)
            {
                counter.Subtract(claimed);
                claimed = 0;
            }
        }

        while (true)
        {
            cancel.ThrowIfCancellationRequested();
            if (failures >= 3)
            {
                throw new UploadException($"{NetworkError}: se agotaron los reintentos");
            }

            if (failures > 0)
            {
                await Task.Delay(failures == 1 ? RetryDelay1 : RetryDelay2, cancel).ConfigureAwait(false);
            }

            var (status, text, serverOffset, _) = await SendChunkAsync(
                host, key, uploadId, handle, offset, length, buffer, Report, cancel).ConfigureAwait(false);

            if (status == HttpStatusCode.OK)
            {
                if (serverOffset < 0)
                {
                    throw new UploadException($"{NetworkError}: respuesta sin offset");
                }

                Settle(true);
                return (false, serverOffset);
            }

            if (status == HttpStatusCode.Conflict)
            {
                if (IsChunkInProgress(text))
                {
                    Settle(false);
                    if (++conflicts > 6)
                    {
                        throw new UploadException("El servidor no termina de aceptar el trozo");
                    }

                    await Task.Delay(InProgressDelay, cancel).ConfigureAwait(false);
                    continue;
                }

                // Older servers answer a partial write with the real offset.
                if (serverOffset >= 0)
                {
                    Settle(false);
                    return (false, serverOffset);
                }

                throw new UploadException(ApiError(status, text));
            }

            if (status == HttpStatusCode.NotFound)
            {
                Settle(false);
                return (true, -1);
            }

            if (status == HttpStatusCode.BadRequest)
            {
                Settle(false);
                throw new UploadException(ApiError(status, text));
            }

            if (status == (HttpStatusCode)0 || (int)status >= 500)
            {
                Settle(false);
                failures++;
                var current = await GetSessionAsync(host, key, uploadId, cancel).ConfigureAwait(false);
                if (current.Lost)
                {
                    return (true, -1);
                }

                // A lost response may have been committed: skip it if GET says it is no longer missing.
                if (current.Missing is not null && !current.Missing.Contains(offset))
                {
                    Settle(true);
                    return (false, current.Offset >= 0 ? current.Offset : offset + length);
                }

                if (current.Offset >= offset + length)
                {
                    Settle(true);
                    return (false, current.Offset);
                }

                continue;
            }

            Settle(false);
            throw new UploadException(ApiError(status, text));
        }
    }

    private static bool IsChunkInProgress(string text)
    {
        try
        {
            using var document = JsonDocument.Parse(text);
            if (document.RootElement.ValueKind == JsonValueKind.Object
                && document.RootElement.TryGetProperty("error", out var error)
                && error.ValueKind == JsonValueKind.String)
            {
                return error.GetString()?.Contains("chunk in progress", StringComparison.OrdinalIgnoreCase) == true;
            }
        }
        catch (JsonException)
        {
            // Fall through to a plain-text server.
        }

        return text.Contains("chunk in progress", StringComparison.OrdinalIgnoreCase);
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
    private async Task<(HttpStatusCode Status, string Text, long Offset, long Received)> SendChunkAsync(
        string host, string key, string uploadId, SafeFileHandle handle, long offset, int length,
        byte[] buffer, Action<long> report, CancellationToken cancel)
    {
        using var timeout = new CancellationTokenSource(ChunkTimeout);
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(cancel, timeout.Token);
        try
        {
            using var content = new FileRangeContent(handle, offset, length, buffer, report);
            content.Headers.ContentType = new MediaTypeHeaderValue("application/offset+octet-stream");
            using var request = Authorized(HttpMethod.Patch, $"{host}/api/v1/uploads/{uploadId}", key);
            request.Headers.TryAddWithoutValidation("Upload-Offset", offset.ToString(CultureInfo.InvariantCulture));
            request.Content = content;
            using var response = await _http.SendAsync(request, linked.Token).ConfigureAwait(false);
            var text = await response.Content.ReadAsStringAsync(linked.Token).ConfigureAwait(false);
            if (response.IsSuccessStatusCode || response.StatusCode == HttpStatusCode.Conflict)
            {
                var ack = JsonSerializer.Deserialize(text, UploadJson.Default.ChunkAck);
                var parsedOffset = ack?.Offset ?? -1;
                if (parsedOffset < 0 && response.IsSuccessStatusCode)
                {
                    throw new UploadException($"{NetworkError}: respuesta sin offset");
                }

                return (response.StatusCode, text, parsedOffset, ack?.Received ?? -1);
            }

            return (response.StatusCode, text, -1, -1);
        }
        catch (Exception e) when (e is HttpRequestException or IOException or UriFormatException or InvalidOperationException or JsonException
            || (e is OperationCanceledException && !cancel.IsCancellationRequested))
        {
            return ((HttpStatusCode)0, e.Message, -1, -1);
        }
    }

    /// <summary>Status, including the offsets still missing, used to avoid resending committed chunks.</summary>
    private async Task<(bool Lost, long Offset, long[]? Missing)> GetSessionAsync(
        string host, string key, string uploadId, CancellationToken cancel)
    {
        try
        {
            using var timeout = new CancellationTokenSource(StatusTimeout);
            using var linked = CancellationTokenSource.CreateLinkedTokenSource(cancel, timeout.Token);
            using var request = Authorized(HttpMethod.Get, $"{host}/api/v1/uploads/{uploadId}", key);
            using var response = await _http.SendAsync(request, linked.Token).ConfigureAwait(false);
            var text = await response.Content.ReadAsStringAsync(linked.Token).ConfigureAwait(false);
            if (response.StatusCode == HttpStatusCode.NotFound)
            {
                return (true, -1, null);
            }

            if (!response.IsSuccessStatusCode)
            {
                return (false, -1, null);
            }

            var status = JsonSerializer.Deserialize(text, UploadJson.Default.UploadStatus);
            return (false, status?.Offset ?? -1, status?.Missing);
        }
        catch (Exception e) when (e is HttpRequestException or IOException or UriFormatException or InvalidOperationException
            or JsonException or OperationCanceledException)
        {
            return (false, -1, null);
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

    /// <summary>Monotonic whole-percent progress across all workers; 100 % is published explicitly.</summary>
    private sealed class ProgressCounter(long total, Action<int>? report)
    {
        private readonly object _gate = new();
        private long _sent;
        private int _reported = -1;

        public void Add(long bytes)
        {
            if (bytes <= 0)
            {
                return;
            }

            Interlocked.Add(ref _sent, bytes);
            Publish(Interlocked.Read(ref _sent), finished: false);
        }

        public void Subtract(long bytes)
        {
            if (bytes > 0)
            {
                Interlocked.Add(ref _sent, -bytes);
            }
        }

        public void Reset() => Interlocked.Exchange(ref _sent, 0);

        public void Finish() => Publish(total, finished: true);

        private void Publish(long sent, bool finished)
        {
            if (report is null)
            {
                return;
            }

            // The last byte is not the end: 100 % belongs to the complete response.
            var percent = total == 0
                ? (finished ? 100 : 0)
                : (int)Math.Clamp(sent * 100 / total, 0, finished ? 100 : 99);
            lock (_gate)
            {
                if (percent <= _reported)
                {
                    return;
                }

                _reported = percent;
            }

            report(percent);
        }
    }

    /// <summary>Streams one file range from disk, a few blocks at a time, with no chunk-sized buffer.</summary>
    internal sealed class FileRangeContent : HttpContent
    {
        private readonly SafeFileHandle _handle;
        private readonly long _offset;
        private readonly int _length;
        private readonly byte[] _buffer;
        private readonly Action<long>? _report;

        internal FileRangeContent(SafeFileHandle handle, long offset, int length, byte[] buffer, Action<long>? report)
        {
            _handle = handle;
            _offset = offset;
            _length = length;
            _buffer = buffer;
            _report = report;
        }

        protected override Task SerializeToStreamAsync(Stream stream, TransportContext? context) =>
            SerializeToStreamAsync(stream, context, CancellationToken.None);

        protected override async Task SerializeToStreamAsync(Stream stream, TransportContext? context, CancellationToken cancellationToken)
        {
            var block = Math.Min(_buffer.Length, BufferSize);
            var position = _offset;
            var remaining = _length;
            long sent = 0;
            while (remaining > 0)
            {
                var count = (int)Math.Min(block, remaining);
                var read = await RandomAccess.ReadAsync(_handle, _buffer.AsMemory(0, count), position, cancellationToken).ConfigureAwait(false);
                if (read == 0)
                {
                    throw new IOException("El clip cambió durante la subida");
                }

                await stream.WriteAsync(_buffer.AsMemory(0, read), cancellationToken).ConfigureAwait(false);
                position += read;
                remaining -= read;
                sent += read;
                _report?.Invoke(sent);
            }
        }

        protected override bool TryComputeLength(out long length)
        {
            length = _length;
            return true;
        }
    }

    /// <summary>Streams bytes from disk and reports how many have left this request.</summary>
    private sealed class ProgressContent(Stream source, Action<long>? report) : HttpContent
    {
        protected override Task SerializeToStreamAsync(Stream stream, TransportContext? context) =>
            SerializeToStreamAsync(stream, context, CancellationToken.None);

        protected override async Task SerializeToStreamAsync(Stream stream, TransportContext? context, CancellationToken cancellationToken)
        {
            var buffer = new byte[BufferSize];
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
