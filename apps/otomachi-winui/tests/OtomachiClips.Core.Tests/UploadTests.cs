using System.Collections.Concurrent;
using System.Net;
using System.Net.Sockets;
using System.Text;
using OtomachiClips.Core.Upload;

namespace OtomachiClips.Core.Tests;

public sealed class UploadTests
{
    private const string Sessions = "/api/v1/uploads";
    private const string Session = Sessions + "/test-id";
    private const string Me = "/api/v1/me";
    private const string MeWithSubdomain = """{"username":"neo","subdomain":"neo","subdomainDomain":"example.org"}""";
    private const string Created = """{"uploadId":"test-id","chunkSize":4,"offset":0,"parallel":2}""";
    private const string Sequential = """{"uploadId":"test-id","chunkSize":4,"offset":0}""";
    private const string Uploaded = """{"id":"abc1234","url":"/abc1234","raw_url":"/r/abc1234","delete_url":"/delete/tok123","size":10,"mime":"video/mp4"}""";
    private static readonly TimeSpan RequestLimit = TimeSpan.FromSeconds(6);

    [Fact]
    public async Task Streams_concurrent_ranges_on_separate_connections_and_saves_the_completed_link()
    {
        var lastChunk = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var host = new MockHost(async request =>
        {
            if (request is { Method: "PATCH", Offset: "0" })
            {
                await lastChunk.Task.WaitAsync(RequestLimit, TestContext.Current.CancellationToken);
            }
            else if (request is { Method: "PATCH", Offset: "8" })
            {
                lastChunk.SetResult();
            }

            return UsualResponse(request);
        });
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", "abcdefghij");
        var progress = new List<int>();
        using var client = new MediaHostClient(host.Origin);

        var info = await client.UploadAsync("good", clip, progress.Add, TestContext.Current.CancellationToken);

        Assert.Equal("https://neo.example.org/abc1234", info.Url);
        Assert.Equal(("abc1234", "tok123"), (info.Id, info.DeleteToken));
        var requests = host.Requests.ToArray();
        Assert.Equal(("POST", Session + "/complete"), (requests[^1].Method, requests[^1].Path));
        Assert.Empty(requests[^1].Body);
        var create = Assert.Single(requests, r => r.Path == Sessions);
        Assert.Contains("\"name\": \"clip.mp4\"", create.Body);
        Assert.Contains("\"size\": 10", create.Body);
        var chunks = requests.Where(r => r.Method == "PATCH").OrderBy(r => r.Offset, StringComparer.Ordinal).ToArray();
        Assert.Equal([("0", "abcd", 4L), ("4", "efgh", 4L), ("8", "ij", 2L)],
            chunks.Select(r => (r.Offset, r.Body, r.Length)));
        Assert.NotEqual(chunks[0].Port, chunks[1].Port);
        Assert.All(chunks, request => Assert.Equal(HttpVersion.Version11, request.Version));
        Assert.Equal(100, progress[^1]);
        Assert.Equal(progress.Distinct().Order(), progress);
        Assert.Equal(info, UploadInfo.Read(clip));
        UploadInfo.Remove(clip);
        Assert.Null(UploadInfo.Read(clip));
    }

    [Fact]
    public async Task Old_sessions_are_sequential_and_use_the_api_origin_as_the_default_link()
    {
        using var host = new MockHost(request => Task.FromResult(request.Path switch
        {
            Me => (200, """{"username":"neo","subdomain":null}"""),
            Sessions => (201, Sequential),
            _ => UsualResponse(request),
        }));
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", "abcdefghij");
        using var client = new MediaHostClient(host.Origin);

        var info = await client.UploadAsync("good", clip, cancel: TestContext.Current.CancellationToken);

        Assert.Equal(new Uri(host.Origin, "/abc1234").AbsoluteUri, info.Url);
        Assert.Equal(["0", "4", "8"], host.Requests.Where(r => r.Method == "PATCH").Select(r => r.Offset));
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task Retries_conflict_then_checks_missing_after_a_server_error(bool alreadyReceived)
    {
        var attempts = 0;
        var missing = alreadyReceived ? "[4]" : "[0,4]";
        using var host = new MockHost(request => Task.FromResult(request switch
        {
            { Path: Sessions } => (201, Sequential),
            { Method: "GET", Path: Session } => (200, $$"""{"offset":0,"received":0,"missing":{{missing}}}"""),
            { Method: "PATCH", Offset: "0" } => ++attempts switch
            {
                1 => (409, """{"error":"chunk in progress","offset":0}"""),
                2 => (503, """{"error":"temporarily unavailable"}"""),
                _ => UsualResponse(request),
            },
            _ => UsualResponse(request),
        }));
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", "abcdefg");
        using var client = new MediaHostClient(host.Origin);
        var progress = new List<int>();

        await client.UploadAsync("good", clip, progress.Add, TestContext.Current.CancellationToken);

        Assert.Equal(alreadyReceived ? 2 : 3, attempts);
        Assert.Single(host.Requests, r => r is { Method: "GET", Path: Session });
        Assert.Equal(100, progress[^1]);
        Assert.Equal(progress.Distinct().Order(), progress);
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task A_missing_session_restarts_once(bool recovered)
    {
        var sessions = 0;
        using var host = new MockHost(request =>
        {
            if (request.Path == Sessions)
            {
                sessions++;
                return Task.FromResult((201, Sequential));
            }

            return Task.FromResult(request.Method == "PATCH" && (sessions == 1 || !recovered)
                ? (404, """{"error":"upload not found"}""")
                : UsualResponse(request));
        });
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", "abcdefghij");
        using var client = new MediaHostClient(host.Origin);
        var progress = new List<int>();
        var upload = client.UploadAsync("good", clip, progress.Add, TestContext.Current.CancellationToken);

        if (recovered)
        {
            Assert.Equal("abc1234", (await upload).Id);
            Assert.Equal(progress.Distinct().Order(), progress);
        }
        else
        {
            Assert.Equal("upload not found", (await Assert.ThrowsAsync<UploadException>(() => upload)).Message);
            Assert.Null(UploadInfo.Read(clip));
        }

        Assert.Equal(2, sessions);
    }

    [Fact]
    public async Task Cancelling_deletes_the_session_without_completing()
    {
        var sending = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var deleted = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var host = new MockHost(async request =>
        {
            if (request.Method == "PATCH")
            {
                sending.TrySetResult();
                await deleted.Task.WaitAsync(RequestLimit, TestContext.Current.CancellationToken);
            }
            else if (request.Method == "DELETE")
            {
                deleted.SetResult();
            }

            return UsualResponse(request);
        });
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", "abcdefghij");
        using var client = new MediaHostClient(host.Origin);
        using var cancel = CancellationTokenSource.CreateLinkedTokenSource(TestContext.Current.CancellationToken);
        var upload = client.UploadAsync("good", clip, cancel: cancel.Token);
        await sending.Task.WaitAsync(RequestLimit, cancel.Token);

        await cancel.CancelAsync();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => upload);

        Assert.Single(host.Requests, r => r is { Method: "DELETE", Path: Session });
        Assert.DoesNotContain(host.Requests, r => r.Path.EndsWith("/complete", StringComparison.Ordinal));
        Assert.Null(UploadInfo.Read(clip));
    }

    [Fact]
    public async Task Invalid_chunks_abort_without_retrying_or_completing()
    {
        using var host = new MockHost(request => Task.FromResult(request switch
        {
            { Path: Sessions } => (201, Sequential),
            { Method: "PATCH" } => (400, """{"error":"chunk size mismatch"}"""),
            _ => UsualResponse(request),
        }));
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", "abcdefg");
        using var client = new MediaHostClient(host.Origin);

        var error = await Assert.ThrowsAsync<UploadException>(
            () => client.UploadAsync("good", clip, cancel: TestContext.Current.CancellationToken));

        Assert.Equal("chunk size mismatch", error.Message);
        Assert.Single(host.Requests, r => r.Method == "PATCH");
        Assert.Single(host.Requests, r => r.Method == "DELETE");
        Assert.DoesNotContain(host.Requests, r => r.Path.EndsWith("/complete", StringComparison.Ordinal));
    }

    [Theory]
    [InlineData("good", "Respuesta inesperada del servidor (HTTP 302)")]
    [InlineData("bad", "invalid api key")]
    public async Task Redirects_are_never_followed_and_unauthorized_errors_surface(string key, string message)
    {
        using var host = new MockHost(_ => Task.FromResult((302, "{}")));
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", "abcdefg");
        using var client = new MediaHostClient(host.Origin);

        var error = await Assert.ThrowsAsync<UploadException>(
            () => client.UploadAsync(key, clip, cancel: TestContext.Current.CancellationToken));

        Assert.Equal(message, error.Message);
        Assert.Equal(Me, Assert.Single(host.Requests).Path);
    }

    private static (int Status, string Body) UsualResponse(RecordedRequest request) => request switch
    {
        { Path: Me } => (200, MeWithSubdomain),
        { Path: Sessions } => (201, Created),
        { Method: "PATCH" } => (200, """{"offset":0,"received":4}"""),
        { Method: "DELETE" } => (204, ""),
        { Path: Session + "/complete" } => (201, Uploaded),
        _ => (404, "{}"),
    };

    private sealed record RecordedRequest(string Method, string Path, string? Offset, string Body, long Length,
        int Port, Version Version);

    private sealed class MockHost : IDisposable
    {
        private readonly HttpListener _listener = new();

        public MockHost(Func<RecordedRequest, Task<(int Status, string Body)>> respond)
        {
            var probe = new TcpListener(IPAddress.Loopback, 0);
            probe.Start();
            Origin = new Uri($"http://127.0.0.1:{((IPEndPoint)probe.LocalEndpoint).Port}/");
            probe.Stop();
            _listener.Prefixes.Add(Origin.AbsoluteUri);
            _listener.Start();
            _ = ServeAsync(respond);
        }

        public Uri Origin { get; }
        public ConcurrentQueue<RecordedRequest> Requests { get; } = new();
        public void Dispose() => _listener.Close();

        private async Task ServeAsync(Func<RecordedRequest, Task<(int Status, string Body)>> respond)
        {
            while (_listener.IsListening)
            {
                HttpListenerContext context;
                try
                {
                    context = await _listener.GetContextAsync();
                }
                catch (Exception e) when (e is HttpListenerException or ObjectDisposedException)
                {
                    return;
                }

                _ = RespondAsync(context, respond);
            }
        }

        private async Task RespondAsync(
            HttpListenerContext context, Func<RecordedRequest, Task<(int Status, string Body)>> respond)
        {
            try
            {
                var request = context.Request;
                using var reader = new StreamReader(request.InputStream, Encoding.Latin1);
                var body = await reader.ReadToEndAsync();
                var received = new RecordedRequest(request.HttpMethod, request.Url!.AbsolutePath,
                    request.Headers["Upload-Offset"], body, request.ContentLength64, request.RemoteEndPoint.Port,
                    request.ProtocolVersion);
                Requests.Enqueue(received);
                var (status, reply) = request.Headers["X-API-Key"] == "good"
                    ? await respond(received)
                    : (401, """{"error":"invalid api key"}""");
                context.Response.StatusCode = status;
                context.Response.ContentType = "application/json";
                if (status == 302)
                {
                    context.Response.RedirectLocation = Origin + "redirected";
                }

                await context.Response.OutputStream.WriteAsync(Encoding.UTF8.GetBytes(reply));
                context.Response.Close();
            }
            catch (Exception e) when (e is HttpListenerException or ObjectDisposedException)
            {
                context.Response.Abort();
            }
            catch (TimeoutException)
            {
                context.Response.StatusCode = 408;
                context.Response.Close();
            }
        }
    }
}
