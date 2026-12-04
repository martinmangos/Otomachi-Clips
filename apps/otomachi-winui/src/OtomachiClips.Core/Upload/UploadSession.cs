using System.Globalization;
using System.Net;
using System.Net.Http.Json;
using Microsoft.Win32.SafeHandles;

namespace OtomachiClips.Core.Upload;

internal sealed class UploadSession(UploadHttp http, string path, SafeFileHandle file, long size)
{
    private const string UploadsPath = "/api/v1/uploads";
    private static readonly TimeSpan ConflictDelay = TimeSpan.FromMilliseconds(500);
    private static readonly TimeSpan[] RetryDelays = [TimeSpan.FromSeconds(1), TimeSpan.FromSeconds(3)];

    public static async Task<UploadSession> CreateAsync(
        UploadHttp http, string name, SafeFileHandle file, long size, CancellationToken cancel)
    {
        using var request = http.Request(HttpMethod.Post, UploadsPath);
        request.Content = JsonContent.Create(new CreateUpload(name, size), UploadJson.Default.CreateUpload);
        var session = await http.ReadAsync(request, UploadJson.Default.CreatedUpload, cancel).ConfigureAwait(false);
        if (string.IsNullOrWhiteSpace(session.UploadId))
        {
            throw new UploadException("El servidor no devolvió una sesión de subida.");
        }

        return new UploadSession(http, $"{UploadsPath}/{Uri.EscapeDataString(session.UploadId)}", file, size)
        {
            ChunkSize = session.ChunkSize,
            WorkerCount = session.Parallel ?? 1,
        };
    }

    private long ChunkSize { get; init; }
    private int WorkerCount { get; init; }

    public async Task<UploadResponse> FinishAsync(UploadProgress progress, CancellationToken cancel)
    {
        if (ChunkSize <= 0 || WorkerCount <= 0)
        {
            throw new UploadException("El servidor devolvió parámetros de subida no válidos.");
        }

        var chunks = (size - 1) / ChunkSize + 1;
        await Parallel.ForEachAsync(
            Offsets(),
            new ParallelOptions { MaxDegreeOfParallelism = (int)Math.Min(WorkerCount, chunks), CancellationToken = cancel },
            (offset, stop) => SendChunkAsync(offset, progress, stop)).ConfigureAwait(false);

        using var request = http.Request(HttpMethod.Post, path + "/complete");
        return await http.ReadAsync(request, UploadJson.Default.UploadResponse, cancel).ConfigureAwait(false);
    }

    public async Task DeleteAsync()
    {
        using var deadline = new CancellationTokenSource(UploadHttp.RequestTimeout);
        try
        {
            using var request = http.Request(HttpMethod.Delete, path);
            await http.SendAsync(request, deadline.Token).ConfigureAwait(false);
        }
        catch (Exception e) when (e is UploadException or OperationCanceledException)
        {
            // The session may already be gone. Keep the original failure or cancellation.
        }
    }

    private IEnumerable<long> Offsets()
    {
        for (long offset = 0; offset < size; offset += LengthAt(offset))
        {
            yield return offset;
        }
    }

    private long LengthAt(long offset) => Math.Min(ChunkSize, size - offset);

    private async ValueTask SendChunkAsync(long offset, UploadProgress progress, CancellationToken cancel)
    {
        var length = LengthAt(offset);
        long sentForChunk = 0;
        void Report(long sent)
        {
            if (sent > sentForChunk)
            {
                progress.Add(sent - sentForChunk);
                sentForChunk = sent;
            }
        }

        var retry = 0;
        while (true)
        {
            try
            {
                using var request = http.Request(HttpMethod.Patch, path);
                request.Headers.Add("Upload-Offset", offset.ToString(CultureInfo.InvariantCulture));
                request.Content = new ChunkContent(file, offset, length, Report);
                await http.SendAsync(request, cancel).ConfigureAwait(false);
                Report(length);
                return;
            }
            catch (UploadException e) when (e.StatusCode == HttpStatusCode.Conflict && e.Message == "chunk in progress")
            {
                await Task.Delay(ConflictDelay, cancel).ConfigureAwait(false);
            }
            catch (UploadException e) when (e.IsTransient && retry < RetryDelays.Length)
            {
                await Task.Delay(RetryDelays[retry++], cancel).ConfigureAwait(false);
                if (await WasReceivedAsync(offset, length, cancel).ConfigureAwait(false))
                {
                    Report(length);
                    return;
                }
            }
        }
    }

    private async Task<bool> WasReceivedAsync(long offset, long length, CancellationToken cancel)
    {
        using var statusTimeout = CancellationTokenSource.CreateLinkedTokenSource(cancel);
        statusTimeout.CancelAfter(UploadHttp.RequestTimeout);
        try
        {
            using var request = http.Request(HttpMethod.Get, path);
            var status = await http.ReadAsync(request, UploadJson.Default.UploadStatus, statusTimeout.Token)
                .ConfigureAwait(false);
            return status.Missing is { } missing ? !missing.Contains(offset) : status.Offset >= offset + length;
        }
        catch (Exception e) when (e is UploadException { IsTransient: true }
            || (e is OperationCanceledException && !cancel.IsCancellationRequested))
        {
            // Retrying a chunk whose status is unknown is safe.
            return false;
        }
    }
}

internal sealed class UploadProgress(long size, Action<int>? report)
{
    private readonly Lock _gate = new();
    private long _sent;
    private int _percent;

    public void Add(long bytes)
    {
        lock (_gate)
        {
            _sent += bytes;
            var percent = Math.Min((int)(_sent * 100.0 / size), 99);
            if (percent > _percent)
            {
                _percent = percent;
                report?.Invoke(percent);
            }
        }
    }

    public void Restart() => _sent = 0; // The previous workers have all finished.

    public void Finish() => report?.Invoke(100);
}
