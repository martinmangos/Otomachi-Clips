using System.Net;
using System.Text;
using System.Text.Json;
using OtomachiClips.Core.Upload;

namespace OtomachiClips.Core.Tests;

/// <summary>
/// The resumable protocol against a scripted handler: no sockets, no new packages.
/// The fake keeps the bytes it has really received, so a resync can be verified.
/// </summary>
public sealed class ChunkedUploadTests
{
    private const string Me = """{"username":"neo","subdomain":null,"subdomainDomain":"example.org"}""";
    private const string Uploaded = """{"id":"abc1234","url":"/abc1234","raw_url":"/r/abc1234","delete_url":"/delete/tok123","size":1,"mime":"video/mp4"}""";
    private const string ClipName = "clip.mp4";

    private sealed class FakeHost(byte[] file, int chunkSize) : HttpMessageHandler
    {
        private readonly MemoryStream _received = new();

        public int ChunkSize { get; } = chunkSize;
        public byte[] File { get; } = file;
        public List<(string Method, string Path)> Calls { get; } = [];
        public List<long> Offsets { get; } = [];
        public List<string> CreateBodies { get; } = [];
        public HashSet<int> ConflictPatches { get; } = [];
        public HashSet<int> NotFoundPatches { get; } = [];
        public HashSet<int> ServerErrorPatches { get; } = [];
        public HashSet<int> NetworkFailPatches { get; } = [];
        public HashSet<int> NetworkFailAfterWritePatches { get; } = [];
        public HashSet<int> CreateNotFoundSessions { get; } = [];
        public CancellationTokenSource? CancelOnCreate { get; set; }
        public int PatchCount { get; private set; }
        public int Gets { get; private set; }
        public int Deletes { get; private set; }
        public int Completes { get; private set; }
        public int Sessions { get; private set; }
        public byte[] Received => _received.ToArray();
        public byte[] CompletedBytes { get; private set; } = [];
        public string? LastContentType { get; private set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            var path = request.RequestUri!.AbsolutePath;
            Calls.Add((request.Method.Method, path));

            if (path == "/api/v1/me")
            {
                return Json(HttpStatusCode.OK, Me);
            }

            if (path == "/api/v1/upload")
            {
                return Json(HttpStatusCode.Created, Uploaded);
            }

            if (path == "/api/v1/uploads" && request.Method == HttpMethod.Post)
            {
                Sessions++;
                CreateBodies.Add(await request.Content!.ReadAsStringAsync(cancellationToken));
                if (CreateNotFoundSessions.Contains(Sessions))
                {
                    return Json(HttpStatusCode.NotFound, """{"error":"upload not found"}""");
                }

                CancelOnCreate?.Cancel();
                return Json(HttpStatusCode.Created, $"{{\"uploadId\":\"u{Sessions}\",\"chunkSize\":{ChunkSize},\"offset\":0}}");
            }

            if (path.StartsWith("/api/v1/uploads/", StringComparison.Ordinal) && request.Method == HttpMethod.Patch)
            {
                PatchCount++;
                var offset = long.Parse(request.Headers.GetValues("Upload-Offset").Single(), System.Globalization.CultureInfo.InvariantCulture);
                Offsets.Add(offset);
                LastContentType = request.Content!.Headers.ContentType?.MediaType;

                if (NetworkFailPatches.Contains(PatchCount))
                {
                    throw new HttpRequestException("fake network failure");
                }

                if (NotFoundPatches.Contains(PatchCount))
                {
                    return Json(HttpStatusCode.NotFound, """{"error":"upload not found"}""");
                }

                if (ServerErrorPatches.Contains(PatchCount))
                {
                    return Json(HttpStatusCode.ServiceUnavailable, """{"error":"busy"}""");
                }

                var chunk = await request.Content.ReadAsByteArrayAsync(cancellationToken);
                if (_received.Length != offset)
                {
                    return Json(HttpStatusCode.Conflict, $"{{\"error\":\"offset mismatch\",\"offset\":{_received.Length}}}");
                }

                if (ConflictPatches.Contains(PatchCount))
                {
                    // The server kept only the first two bytes of this chunk.
                    _received.Write(chunk, 0, Math.Min(2, chunk.Length));
                    return Json(HttpStatusCode.Conflict, $"{{\"error\":\"offset mismatch\",\"offset\":{_received.Length}}}");
                }

                _received.Write(chunk, 0, chunk.Length);
                if (NetworkFailAfterWritePatches.Contains(PatchCount))
                {
                    throw new HttpRequestException("fake lost response after commit");
                }

                return Json(HttpStatusCode.OK, $"{{\"offset\":{_received.Length}}}");
            }

            if (path.StartsWith("/api/v1/uploads/", StringComparison.Ordinal) && request.Method == HttpMethod.Get)
            {
                Gets++;
                return Json(HttpStatusCode.OK, $"{{\"offset\":{_received.Length},\"size\":{File.Length}}}");
            }

            if (path.EndsWith("/complete", StringComparison.Ordinal) && request.Method == HttpMethod.Post)
            {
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

        private static HttpResponseMessage Json(HttpStatusCode status, string body) => new(status)
        {
            Content = new StringContent(body, Encoding.UTF8, "application/json"),
        };
    }

    private static (MediaHostClient Client, FakeHost Host) NewClient(byte[] file, int chunkSize)
    {
        var host = new FakeHost(file, chunkSize);
        // Threshold is injectable for tests only; production stays at 90 MiB.
        var client = new MediaHostClient(host) { SingleRequestLimit = 8 };
        return (client, host);
    }

    private static (string Path, byte[] Bytes) MakeClip(TempDir dir, string content)
    {
        var path = dir.File(ClipName, content);
        return (path, Encoding.ASCII.GetBytes(content));
    }

    [Fact]
    public async Task Large_clip_uses_sessions_with_exact_offsets_and_whole_file_progress()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, "0123456789abcdefghijklmnopqrstuvwxyz");
        var (client, host) = NewClient(bytes, 7);
        var progress = new List<int>();

        var info = await client.UploadAsync("http://127.0.0.1:1", "good", clip, progress.Add, TestContext.Current.CancellationToken);

        Assert.Equal(new long[] { 0, 7, 14, 21, 28, 35 }, host.Offsets);
        Assert.Equal(bytes, host.Received);
        Assert.Equal(bytes, host.CompletedBytes);
        Assert.Equal("application/offset+octet-stream", host.LastContentType);
        Assert.Equal(1, host.Completes);
        Assert.Equal(1, host.Sessions);
        Assert.DoesNotContain(host.Calls, c => c.Path == "/api/v1/upload");
        using var create = JsonDocument.Parse(Assert.Single(host.CreateBodies));
        Assert.Equal(ClipName, create.RootElement.GetProperty("name").GetString());
        Assert.Equal(bytes.Length, create.RootElement.GetProperty("size").GetInt64());
        Assert.Equal("http://127.0.0.1:1/abc1234", info.Url);
        Assert.Equal("tok123", info.DeleteToken);
        Assert.Equal(info, UploadInfo.Read(clip));
        Assert.Equal(100, progress[^1]);
        Assert.All(progress.Skip(1).Select((value, i) => value - progress[i]), delta => Assert.True(delta > 0));
    }

    [Fact]
    public async Task A_409_resynchronises_the_file_stream_and_finishes()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, "0123456789abcdefghijklmnopqrstuvwxyz");
        var (client, host) = NewClient(bytes, 7);
        host.ConflictPatches.Add(1);
        var progress = new List<int>();

        var info = await client.UploadAsync("http://127.0.0.1:1", "good", clip, progress.Add, TestContext.Current.CancellationToken);

        Assert.Equal(bytes, host.Received);
        Assert.True(host.Offsets.Contains(2), "the client must seek to the server's real offset");
        Assert.Equal(1, host.Completes);
        Assert.Equal(info, UploadInfo.Read(clip));
        Assert.Equal(100, progress[^1]);
        Assert.All(progress.Skip(1).Select((value, i) => value - progress[i]), delta => Assert.True(delta > 0));
    }

    [Fact]
    public async Task A_network_failure_refreshes_the_offset_then_retries()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, "0123456789abcdefghijklmnopqrstuvwxyz");
        var (client, host) = NewClient(bytes, 7);
        host.NetworkFailPatches.Add(1);

        var info = await client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken);

        Assert.True(host.Gets >= 1, "the real offset must be read after a network failure");
        Assert.Equal(0, host.Offsets[0]);
        Assert.Equal(bytes, host.Received);
        Assert.Equal(1, host.Completes);
        Assert.Equal(info, UploadInfo.Read(clip));
    }

    [Fact]
    public async Task A_lost_response_on_the_last_chunk_still_completes()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, "0123456789abcdefghijklmnopqrstuvwxyz");
        var (client, host) = NewClient(bytes, 7);
        // 36 bytes at 7 per chunk: the sixth PATCH is the last one.
        host.NetworkFailAfterWritePatches.Add(6);

        await client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken);

        Assert.True(host.Gets >= 1);
        Assert.Equal(bytes, host.Received);
        Assert.Equal(1, host.Completes);
    }

    [Fact]
    public async Task A_5xx_also_refreshes_the_offset_then_retries()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, "0123456789abcdefghijklmnopqrstuvwxyz");
        var (client, host) = NewClient(bytes, 7);
        host.ServerErrorPatches.Add(1);

        await client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken);

        Assert.True(host.Gets >= 1);
        Assert.Equal(bytes, host.Received);
        Assert.Equal(1, host.Completes);
    }

    [Fact]
    public async Task A_lost_session_restarts_from_zero_once()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, "0123456789abcdefghijklmnopqrstuvwxyz");
        var (client, host) = NewClient(bytes, 7);
        host.NotFoundPatches.Add(1);

        await client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken);

        Assert.Equal(2, host.Sessions);
        Assert.Equal(0, host.Offsets[1]);
        Assert.Equal(bytes, host.Received);
        Assert.Equal(1, host.Completes);
    }

    [Fact]
    public async Task A_second_lost_session_fails_and_aborts()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, "0123456789abcdefghijklmnopqrstuvwxyz");
        var (client, host) = NewClient(bytes, 7);
        host.NotFoundPatches.UnionWith([1, 2]);

        await Assert.ThrowsAsync<UploadException>(() =>
            client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken));

        Assert.Equal(0, host.Completes);
        Assert.Equal(1, host.Deletes);
        Assert.Null(UploadInfo.Read(clip));
    }

    [Fact]
    public async Task Cancellation_aborts_the_session()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, "0123456789abcdefghijklmnopqrstuvwxyz");
        var (client, host) = NewClient(bytes, 7);
        using var cts = new CancellationTokenSource();
        host.CancelOnCreate = cts;

        await Assert.ThrowsAsync<UploadException>(() =>
            client.UploadAsync("http://127.0.0.1:1", "good", clip, null, cts.Token));

        Assert.Equal(1, host.Deletes);
        Assert.Equal(0, host.Completes);
        Assert.Null(UploadInfo.Read(clip));
    }

    [Fact]
    public async Task An_old_server_without_sessions_reports_a_clear_error()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, "0123456789abcdefghijklmnopqrstuvwxyz");
        var (client, host) = NewClient(bytes, 7);
        host.CreateNotFoundSessions.Add(1);

        var error = await Assert.ThrowsAsync<UploadException>(() =>
            client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken));

        Assert.Equal("El servidor no admite archivos de más de 90 MB; actualízalo", error.Message);
        Assert.Equal(0, host.Deletes);
        Assert.Null(UploadInfo.Read(clip));
    }
}
