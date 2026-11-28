using System.Net;
using System.Net.Sockets;
using System.Text;
using OtomachiClips.Core.Upload;

namespace OtomachiClips.Core.Tests;

public sealed class UploadTests
{
    private const string MeWithSubdomain = """{"username":"neo","subdomain":"neo","subdomainDomain":"example.org"}""";
    private const string Uploaded = """{"id":"abc1234","url":"/abc1234","raw_url":"/r/abc1234","delete_url":"/delete/tok123","size":1,"mime":"video/mp4"}""";

    /// <summary>A tiny HTTP server on loopback; requests with the wrong key get a 401.</summary>
    private sealed class MockHost : IDisposable
    {
        private readonly HttpListener _listener = new();

        public MockHost(Dictionary<string, (int Status, string Body)> routes)
        {
            var probe = new TcpListener(IPAddress.Loopback, 0);
            probe.Start();
            var port = ((IPEndPoint)probe.LocalEndpoint).Port;
            probe.Stop();
            Url = $"http://127.0.0.1:{port}";
            _listener.Prefixes.Add(Url + "/");
            _listener.Start();
            _ = ServeAsync(routes);
        }

        public string Url { get; }

        public List<string> Bodies { get; } = [];

        public void Dispose() => _listener.Close();

        private async Task ServeAsync(Dictionary<string, (int Status, string Body)> routes)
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

                using var reader = new StreamReader(context.Request.InputStream, Encoding.Latin1);
                Bodies.Add(await reader.ReadToEndAsync());
                var (status, body) = context.Request.Headers["X-API-Key"] != "good"
                    ? (401, """{"error":"invalid api key"}""")
                    : routes.GetValueOrDefault(context.Request.Url!.AbsolutePath, (404, "{}"));
                var bytes = Encoding.UTF8.GetBytes(body);
                context.Response.StatusCode = status;
                context.Response.ContentType = "application/json";
                await context.Response.OutputStream.WriteAsync(bytes);
                context.Response.Close();
            }
        }
    }

    [Fact]
    public async Task Upload_builds_the_link_reports_progress_and_writes_the_sidecar()
    {
        using var host = new MockHost(new()
        {
            ["/api/v1/me"] = (200, MeWithSubdomain),
            ["/api/v1/upload"] = (201, Uploaded),
        });
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", new string('x', 600_000));
        var progress = new List<int>();
        using var client = new MediaHostClient();

        var info = await client.UploadAsync(host.Url + "/", "good", clip, progress.Add, TestContext.Current.CancellationToken);

        Assert.Equal("https://neo.example.org/abc1234", info.Url);
        Assert.Equal(("abc1234", "tok123"), (info.Id, info.DeleteToken));
        Assert.Equal(100, progress[^1]);
        var request = host.Bodies[^1];
        Assert.Contains("name=file", request.Replace("\"", ""));
        Assert.Contains("video/mp4", request);
        Assert.Contains("\"deleteToken\"", File.ReadAllText(UploadInfo.SidecarPath(clip))); // same keys as the Rust sidecar
        Assert.Equal(info, UploadInfo.Read(clip));
        UploadInfo.Remove(clip);
        Assert.Null(UploadInfo.Read(clip));
    }

    [Fact]
    public async Task Api_errors_surface_their_own_text()
    {
        using var host = new MockHost(new()
        {
            ["/api/v1/me"] = (200, """{"username":"neo","subdomain":null,"subdomainDomain":"example.org"}"""),
            ["/api/v1/upload"] = (413, """{"error":"file too large (max 5 bytes)"}"""),
        });
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4");
        using var client = new MediaHostClient();
        var cancel = TestContext.Current.CancellationToken;

        var tooLarge = await Assert.ThrowsAsync<UploadException>(() => client.UploadAsync(host.Url, "good", clip, null, cancel));
        var badKey = await Assert.ThrowsAsync<UploadException>(() => client.UploadAsync(host.Url, "bad", clip, null, cancel));

        Assert.Equal("file too large (max 5 bytes)", tooLarge.Message);
        Assert.Equal("invalid api key", badKey.Message);
        Assert.Null(UploadInfo.Read(clip));
    }

    [Fact]
    public async Task Test_connection_reports_user_and_link_base_and_checks_the_scheme()
    {
        using var host = new MockHost(new() { ["/api/v1/me"] = (200, MeWithSubdomain) });
        using var client = new MediaHostClient();

        Assert.Equal("neo · https://neo.example.org", await client.TestConnectionAsync(host.Url, "good"));
        await Assert.ThrowsAsync<UploadException>(() => client.TestConnectionAsync("ftp://x", "good"));
    }

    [Fact]
    public async Task A_redirect_is_not_followed_so_the_key_stays_put()
    {
        using var host = new MockHost(new() { ["/api/v1/me"] = (302, "{}") });
        using var client = new MediaHostClient();

        await Assert.ThrowsAsync<UploadException>(() => client.TestConnectionAsync(host.Url, "good"));
        Assert.Single(host.Bodies);
    }

    /// <summary>Cuts the connection mid-body on the first attempts, then answers like the server.</summary>
    private sealed class FlakyHost(int cuts, HttpStatusCode finalStatus = HttpStatusCode.Created) : HttpMessageHandler
    {
        public int Posts { get; private set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancel)
        {
            if (request.RequestUri!.AbsolutePath == "/api/v1/me")
            {
                return new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(MeWithSubdomain) };
            }

            Posts++;
            if (Posts <= cuts)
            {
                // CopyToAsync wraps the stream's IOException in HttpRequestException, like a real reset.
                await request.Content!.CopyToAsync(new CuttingStream(), cancel);
            }

            await request.Content!.CopyToAsync(Stream.Null, cancel);

            return new HttpResponseMessage(finalStatus) { Content = new StringContent(finalStatus == HttpStatusCode.Created ? Uploaded : """{"error":"nope"}""") };
        }
    }

    private sealed class CuttingStream : MemoryStream
    {
        public override Task WriteAsync(byte[] buffer, int offset, int count, CancellationToken cancel) => throw new IOException("reset");

        public override ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancel = default) => throw new IOException("reset");
    }

    [Fact]
    public async Task A_connection_cut_mid_body_is_retried_and_progress_never_goes_back()
    {
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", new string('x', 600_000));
        var progress = new List<int>();
        var host = new FlakyHost(cuts: 2);
        using var client = new MediaHostClient(host);

        var info = await client.UploadAsync("http://h", "good", clip, progress.Add, TestContext.Current.CancellationToken);

        Assert.Equal(3, host.Posts);
        Assert.Equal("abc1234", info.Id);
        Assert.Equal(progress.OrderBy(p => p), progress);
        Assert.Equal(100, progress[^1]);
    }

    [Fact]
    public async Task A_connection_that_keeps_failing_gives_up_after_three_attempts()
    {
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", new string('x', 1000));
        var host = new FlakyHost(cuts: 99);
        using var client = new MediaHostClient(host);

        await Assert.ThrowsAsync<UploadException>(() => client.UploadAsync("http://h", "good", clip, null, TestContext.Current.CancellationToken));

        Assert.Equal(3, host.Posts);
    }

    [Fact]
    public async Task A_4xx_is_not_retried()
    {
        using var dir = new TempDir();
        var clip = dir.File("clip.mp4", new string('x', 1000));
        var host = new FlakyHost(cuts: 0, HttpStatusCode.RequestEntityTooLarge);
        using var client = new MediaHostClient(host);

        await Assert.ThrowsAsync<UploadException>(() => client.UploadAsync("http://h", "good", clip, null, TestContext.Current.CancellationToken));

        Assert.Equal(1, host.Posts);
    }
}
