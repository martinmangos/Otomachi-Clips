using OtomachiClips.Core.Upload;

namespace OtomachiClips.Core.Tests;

/// <summary>Behaviour of the pool advertised by the server in <c>parallel</c>.</summary>
public sealed class ParallelChunkUploadTests
{
    private static (string Path, byte[] Bytes) MakeClip(TempDir dir, int size)
    {
        var bytes = new byte[size];
        for (var i = 0; i < bytes.Length; i++)
        {
            bytes[i] = (byte)(i % 251);
        }

        var path = Path.Combine(dir.Path, "clip.mp4");
        File.WriteAllBytes(path, bytes);
        return (path, bytes);
    }

    private static (MediaHostClient Client, FakeUploadHost Host) NewClient(byte[] bytes, int chunkSize, int? parallel)
    {
        var host = new FakeUploadHost(bytes, chunkSize, parallel);
        // Threshold is injectable for tests only; production stays at 90 MiB.
        return (new MediaHostClient(host) { SingleRequestLimit = 8 }, host);
    }

    private static long[] Offsets(int count, int chunkSize) =>
        Enumerable.Range(0, count).Select(i => (long)i * chunkSize).ToArray();

    [Fact]
    public async Task Pool_overlaps_patches_without_exceeding_parallel_and_rebuilds_the_file()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, 70);
        var (client, host) = NewClient(bytes, 7, 4);
        host.PatchDelay = TimeSpan.FromMilliseconds(80);
        var progress = new List<int>();
        var progressAtComplete = new List<int>();
        host.OnComplete = () => progressAtComplete.AddRange(progress);

        await client.UploadAsync("http://127.0.0.1:1", "good", clip, progress.Add, TestContext.Current.CancellationToken);

        Assert.DoesNotContain(100, progressAtComplete);
        Assert.InRange(host.MaxConcurrentPatches, 2, 4);
        Assert.Equal(Offsets(10, 7), host.Offsets.OrderBy(offset => offset));
        Assert.Equal(10, host.PatchSizes.Count);
        Assert.All(host.PatchSizes, size => Assert.Equal(7, size));
        Assert.Equal(bytes, host.Received);
        Assert.Equal(bytes, host.CompletedBytes);
        Assert.Equal(1, host.Completes);
        Assert.Equal(0, host.Deletes);
        Assert.True(host.AllContentsStreaming);
        Assert.True(host.MaxWriteSize <= MediaHostClient.BufferSize);
        Assert.Equal(progress.OrderBy(p => p), progress);
        Assert.Equal(100, progress[^1]);
    }

    [Fact]
    public async Task No_parallel_in_the_session_keeps_one_patch_at_a_time()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, 35);
        var (client, host) = NewClient(bytes, 7, null);
        host.PatchDelay = TimeSpan.FromMilliseconds(20);

        await client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken);

        Assert.Equal(1, host.MaxConcurrentPatches);
        Assert.Equal(Offsets(5, 7), host.Offsets);
        Assert.Equal(bytes, host.Received);
        Assert.Equal(1, host.Completes);
    }

    [Fact]
    public async Task A_chunk_with_two_network_failures_then_ok_finishes()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, 21);
        var (client, host) = NewClient(bytes, 7, 2);
        host.NetworkFailuresByOffset[0] = 2;
        var progress = new List<int>();

        await client.UploadAsync("http://127.0.0.1:1", "good", clip, progress.Add, TestContext.Current.CancellationToken);

        Assert.Equal(bytes, host.Received);
        Assert.Equal(bytes, host.CompletedBytes);
        Assert.Equal(1, host.Completes);
        Assert.Equal(3, host.Offsets.Count(offset => offset == 0));
        Assert.True(host.Gets >= 2);
        Assert.Equal(progress.OrderBy(p => p), progress);
        Assert.All(progress, percent => Assert.InRange(percent, 0, 100));
        Assert.Equal(100, progress[^1]);
    }

    [Fact]
    public async Task Chunk_in_progress_waits_and_finishes()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, 14);
        var (client, host) = NewClient(bytes, 7, 2);
        host.InProgressOnceOffsets.Add(0);

        await client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken);

        Assert.Equal(2, host.Offsets.Count(offset => offset == 0));
        Assert.Equal(bytes, host.Received);
        Assert.Equal(1, host.Completes);
        Assert.Equal(0, host.Deletes);
    }

    [Fact]
    public async Task A_400_fails_without_retry_and_deletes()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, 70);
        var (client, host) = NewClient(bytes, 7, 4);
        host.BadRequestOffsets.Add(0);

        var error = await Assert.ThrowsAsync<UploadException>(() =>
            client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken));

        Assert.Equal("bad chunk size", error.Message);
        Assert.Single(host.Offsets, offset => offset == 0);
        Assert.Equal(0, host.Gets);
        Assert.Equal(0, host.Completes);
        Assert.Equal(1, host.Deletes);
        Assert.Null(UploadInfo.Read(clip));
    }

    [Fact]
    public async Task A_lost_session_restarts_once_and_completes()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, 21);
        var (client, host) = NewClient(bytes, 7, 3);
        host.OneShotNotFoundOffsets.Add(0);

        await client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken);

        Assert.Equal(2, host.Sessions);
        Assert.Equal(2, host.Offsets.Count(offset => offset == 0));
        Assert.Equal(bytes, host.Received);
        Assert.Equal(bytes, host.CompletedBytes);
        Assert.Equal(1, host.Completes);
        Assert.Equal(0, host.Deletes);
    }

    [Fact]
    public async Task A_second_lost_session_fails_and_deletes()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, 21);
        var (client, host) = NewClient(bytes, 7, 3);
        host.PersistentNotFoundOffsets.Add(0);

        await Assert.ThrowsAsync<UploadException>(() =>
            client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken));

        Assert.Equal(2, host.Sessions);
        Assert.Equal(0, host.Completes);
        Assert.Equal(1, host.Deletes);
        Assert.Null(UploadInfo.Read(clip));
    }

    [Fact]
    public async Task Cancellation_stops_the_workers_and_deletes()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, 70);
        var (client, host) = NewClient(bytes, 7, 4);
        using var cancel = new CancellationTokenSource();
        host.PatchDelay = TimeSpan.FromMilliseconds(80);
        host.CancelOnPatch = cancel;

        await Assert.ThrowsAsync<UploadException>(() =>
            client.UploadAsync("http://127.0.0.1:1", "good", clip, null, cancel.Token));

        Assert.True(host.PatchCount <= 4, "no worker may pick a new chunk after cancellation");
        Assert.Equal(0, host.Completes);
        Assert.Equal(1, host.Deletes);
        Assert.Null(UploadInfo.Read(clip));
    }

    [Fact]
    public async Task A_chunk_larger_than_the_buffer_is_streamed_in_blocks()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, 600 * 1024);
        var (client, host) = NewClient(bytes, 600 * 1024, 2);

        await client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken);

        Assert.Equal([0], host.Offsets);
        Assert.Equal(600 * 1024, Assert.Single(host.PatchSizes));
        Assert.True(host.AllContentsStreaming);
        Assert.InRange(host.MaxWriteSize, 1, MediaHostClient.BufferSize);
        Assert.Equal(bytes, host.Received);
        Assert.Equal(1, host.Completes);
    }

    [Fact]
    public async Task A_committed_chunk_is_not_resent_after_a_lost_response()
    {
        using var dir = new TempDir();
        var (clip, bytes) = MakeClip(dir, 21);
        var (client, host) = NewClient(bytes, 7, 3);
        host.NetworkFailAfterWriteOffsets.Add(0);

        await client.UploadAsync("http://127.0.0.1:1", "good", clip, null, TestContext.Current.CancellationToken);

        Assert.Single(host.Offsets, offset => offset == 0);
        Assert.True(host.Gets >= 1);
        Assert.Equal(bytes, host.Received);
        Assert.Equal(1, host.Completes);
    }
}
