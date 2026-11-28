using System.Net;
using System.Text;
using OtomachiClips.Core.Upload;

namespace OtomachiClips.Core.Tests;

/// <summary>
/// Scripted Media Host: no sockets, keeps the bytes it really received and can delay PATCHes
/// so overlapping requests are observable.
/// </summary>
internal sealed class FakeUploadHost : HttpMessageHandler
{
    private const string Me = """{"username":"neo","subdomain":null,"subdomainDomain":"example.org"}""";
    private const string Uploaded = """{"id":"abc1234","url":"/abc1234","raw_url":"/r/abc1234","delete_url":"/delete/tok123","size":1,"mime":"video/mp4"}""";

    private readonly object _gate = new();
    private readonly SortedDictionary<long, byte[]> _chunks = new();
    private int _active;
    private int _maxActive;
    private int _patchCount;
    private int _sessions;

    public FakeUploadHost(byte[] file, int chunkSize, int? parallel = null)
    {
        File = file;
        ChunkSize = chunkSize;
        Parallel = parallel;
    }

    public byte[] File { get; }
    public int ChunkSize { get; }
    public int? Parallel { get; }

    public List<(string Method, string Path)> Calls { get; } = [];
    public List<long> Offsets { get; } = [];
    public List<int> PatchSizes { get; } = [];
    public List<string> CreateBodies { get; } = [];
    public HashSet<int> ConflictPatches { get; } = [];
    public HashSet<int> NotFoundPatches { get; } = [];
    public HashSet<int> ServerErrorPatches { get; } = [];
    public HashSet<int> NetworkFailPatches { get; } = [];
    public HashSet<int> NetworkFailAfterWritePatches { get; } = [];
    public HashSet<int> CreateNotFoundSessions { get; } = [];
    public HashSet<long> InProgressOnceOffsets { get; } = [];
    public HashSet<long> BadRequestOffsets { get; } = [];
    public HashSet<long> PersistentNotFoundOffsets { get; } = [];
    public HashSet<long> OneShotNotFoundOffsets { get; } = [];
    public HashSet<long> NetworkFailAfterWriteOffsets { get; } = [];
    public Dictionary<long, int> NetworkFailuresByOffset { get; } = [];
    public CancellationTokenSource? CancelOnCreate { get; set; }
    public CancellationTokenSource? CancelOnPatch { get; set; }
    public Action? OnComplete { get; set; }
    public TimeSpan PatchDelay { get; set; }

    public int PatchCount => Volatile.Read(ref _patchCount);
    public int Gets { get; private set; }
    public int Deletes { get; private set; }
    public int Completes { get; private set; }
    public int Sessions => Volatile.Read(ref _sessions);
    public int MaxConcurrentPatches => Volatile.Read(ref _maxActive);
    public int MaxWriteSize { get; private set; }
    public bool AllContentsStreaming { get; private set; } = true;
    public string? LastContentType { get; private set; }
    public byte[] CompletedBytes { get; private set; } = [];

    public byte[] Received
    {
        get
        {
            lock (_gate)
            {
                return _chunks.Values.SelectMany(chunk => chunk).ToArray();
            }
        }
    }

    private long Prefix
    {
        get
        {
            long prefix = 0;
            foreach (var (offset, chunk) in _chunks)
            {
                if (offset > prefix)
                {
                    break;
                }

                prefix += chunk.Length;
            }

            return prefix;
        }
    }

    private long ReceivedBytes
    {
        get
        {
            lock (_gate)
            {
                return _chunks.Values.Sum(chunk => (long)chunk.Length);
            }
        }
    }

    protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
    {
        var path = request.RequestUri!.AbsolutePath;
        lock (_gate)
        {
            Calls.Add((request.Method.Method, path));
        }

        if (path == "/api/v1/me")
        {
            return Json(HttpStatusCode.OK, Me);
        }

        if (path == "/api/v1/upload" && request.Method == HttpMethod.Post)
        {
            return Json(HttpStatusCode.Created, Uploaded);
        }

        if (path == "/api/v1/uploads" && request.Method == HttpMethod.Post)
        {
            var session = Interlocked.Increment(ref _sessions);
            var createBody = await request.Content!.ReadAsStringAsync(cancellationToken).ConfigureAwait(false);
            lock (_gate)
            {
                CreateBodies.Add(createBody);
            }

            if (CreateNotFoundSessions.Contains(session))
            {
                return Json(HttpStatusCode.NotFound, """{"error":"upload not found"}""");
            }

            CancelOnCreate?.Cancel();
            var parallel = Parallel is int count ? $",\"parallel\":{count}" : "";
            return Json(HttpStatusCode.Created, $"{{\"uploadId\":\"u{session}\",\"chunkSize\":{ChunkSize},\"offset\":0{parallel}}}");
        }

        if (path.StartsWith("/api/v1/uploads/", StringComparison.Ordinal) && request.Method == HttpMethod.Patch)
        {
            return await PatchAsync(request, cancellationToken).ConfigureAwait(false);
        }

        if (path.StartsWith("/api/v1/uploads/", StringComparison.Ordinal) && request.Method == HttpMethod.Get)
        {
            Gets++;
            lock (_gate)
            {
                var missing = new List<long>();
                for (var offset = 0L; offset < File.Length; offset += ChunkSize)
                {
                    if (!_chunks.ContainsKey(offset))
                    {
                        missing.Add(offset);
                    }
                }

                return Json(HttpStatusCode.OK,
                    $"{{\"offset\":{Prefix},\"size\":{File.Length},\"received\":{ReceivedBytes},\"missing\":[{string.Join(',', missing)}]}}");
            }
        }

        if (path.EndsWith("/complete", StringComparison.Ordinal) && request.Method == HttpMethod.Post)
        {
            OnComplete?.Invoke();
            Completes++;
            CompletedBytes = Received;
            return Json(HttpStatusCode.Created, Uploaded);
        }

        if (path.StartsWith("/api/v1/uploads/", StringComparison.Ordinal) && request.Method == HttpMethod.Delete)
        {
            Deletes++;
            return new HttpResponseMessage(HttpStatusCode.NoContent);
        }

        return Json(HttpStatusCode.NotFound, "{}");
    }

    private async Task<HttpResponseMessage> PatchAsync(HttpRequestMessage request, CancellationToken cancellationToken)
    {
        var patch = Interlocked.Increment(ref _patchCount);
        var offset = long.Parse(request.Headers.GetValues("Upload-Offset").Single(), System.Globalization.CultureInfo.InvariantCulture);
        lock (_gate)
        {
            Offsets.Add(offset);
            LastContentType = request.Content!.Headers.ContentType?.MediaType;
        }

        var active = Interlocked.Increment(ref _active);
        lock (_gate)
        {
            _maxActive = Math.Max(_maxActive, active);
        }

        try
        {
            if (PatchDelay > TimeSpan.Zero)
            {
                await Task.Delay(PatchDelay, cancellationToken).ConfigureAwait(false);
            }

            CancelOnPatch?.Cancel();

            if (NetworkFailPatches.Contains(patch))
            {
                throw new HttpRequestException("fake network failure");
            }

            if (NotFoundPatches.Contains(patch) || PersistentNotFoundOffsets.Contains(offset)
                || OneShotNotFoundOffsets.Remove(offset))
            {
                return Json(HttpStatusCode.NotFound, """{"error":"upload not found"}""");
            }

            if (ServerErrorPatches.Contains(patch))
            {
                return Json(HttpStatusCode.ServiceUnavailable, """{"error":"busy"}""");
            }

            if (BadRequestOffsets.Contains(offset))
            {
                return Json(HttpStatusCode.BadRequest, """{"error":"bad chunk size"}""");
            }

            if (InProgressOnceOffsets.Remove(offset))
            {
                return Json(HttpStatusCode.Conflict, """{"error":"chunk in progress"}""");
            }

            if (NetworkFailuresByOffset.TryGetValue(offset, out var remaining) && remaining > 0)
            {
                NetworkFailuresByOffset[offset] = remaining - 1;
                throw new HttpRequestException("fake network failure");
            }

            if (request.Content is not MediaHostClient.FileRangeContent)
            {
                lock (_gate)
                {
                    AllContentsStreaming = false;
                }
            }

            var sink = new TrackingStream();
            await request.Content!.CopyToAsync(sink, cancellationToken).ConfigureAwait(false);
            var chunk = sink.ToArray();
            lock (_gate)
            {
                PatchSizes.Add(chunk.Length);
                MaxWriteSize = Math.Max(MaxWriteSize, sink.MaxWrite);
                var prefix = Prefix;

                // An old server only accepts the contiguous offset; a parallel one accepts any.
                if (Parallel is null && offset != prefix)
                {
                    return Json(HttpStatusCode.Conflict, $"{{\"error\":\"offset mismatch\",\"offset\":{prefix}}}");
                }

                // An old server can resync to a partial offset; the parallel one requires alignment.
                if ((Parallel is not null && offset % ChunkSize != 0)
                    || chunk.Length != Math.Min(ChunkSize, File.Length - offset))
                {
                    return Json(HttpStatusCode.BadRequest, """{"error":"bad chunk size"}""");
                }

                var writeLength = ConflictPatches.Contains(patch) ? Math.Min(2, chunk.Length) : chunk.Length;
                _chunks[offset] = chunk[..writeLength];
                if (NetworkFailAfterWritePatches.Contains(patch) || NetworkFailAfterWriteOffsets.Remove(offset))
                {
                    throw new HttpRequestException("fake lost response after commit");
                }

                prefix = Prefix;
                return Json(HttpStatusCode.OK, $"{{\"offset\":{prefix},\"received\":{ReceivedBytes}}}");
            }
        }
        finally
        {
            Interlocked.Decrement(ref _active);
        }
    }

    private static HttpResponseMessage Json(HttpStatusCode status, string body) => new(status)
    {
        Content = new StringContent(body, Encoding.UTF8, "application/json"),
    };

    /// <summary>Records the largest single write: a whole 16 MiB chunk in RAM would show up here.</summary>
    private sealed class TrackingStream : Stream
    {
        private readonly MemoryStream _inner = new();

        public int MaxWrite { get; private set; }

        public byte[] ToArray() => _inner.ToArray();

        public override bool CanRead => false;
        public override bool CanSeek => false;
        public override bool CanWrite => true;
        public override long Length => _inner.Length;
        public override long Position
        {
            get => _inner.Position;
            set => throw new NotSupportedException();
        }

        public override void Flush() { }
        public override int Read(byte[] buffer, int offset, int count) => throw new NotSupportedException();
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();

        public override void Write(byte[] buffer, int offset, int count)
        {
            Track(count);
            _inner.Write(buffer, offset, count);
        }

        public override Task WriteAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken)
        {
            Track(count);
            return _inner.WriteAsync(buffer, offset, count, cancellationToken);
        }

        public override ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default)
        {
            Track(buffer.Length);
            return _inner.WriteAsync(buffer, cancellationToken);
        }

        private void Track(int count)
        {
            if (count > MaxWrite)
            {
                MaxWrite = count;
            }
        }
    }
}
