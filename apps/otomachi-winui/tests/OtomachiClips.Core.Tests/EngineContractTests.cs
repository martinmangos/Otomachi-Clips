using System.Diagnostics;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Library;

namespace OtomachiClips.Core.Tests;

/// <summary>
/// Runs the real Rust engine (simulated capture, temporary pipe, folders and config) and drives it with
/// the C# client. Needs <c>cargo build -p otomachi-engine</c>; skipped when the exe is missing.
/// </summary>
public sealed class EngineContractTests
{
    private static string? FindEngine()
    {
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null; dir = dir.Parent)
        {
            foreach (var profile in (string[])["debug", "release"])
            {
                var exe = Path.Combine(dir.FullName, "target", profile, "otomachi-engine.exe");
                if (File.Exists(exe))
                {
                    return exe;
                }
            }
        }

        return null;
    }

    [Fact]
    public async Task Offline_engine_fails_fast()
    {
        var client = new EngineClient($@"\\.\pipe\otomachi-test-missing-{Guid.NewGuid():N}");
        var watch = Stopwatch.StartNew();

        await Assert.ThrowsAsync<EngineOfflineException>(() => client.GetStatusAsync(TestContext.Current.CancellationToken));

        Assert.True(watch.Elapsed < TimeSpan.FromSeconds(1), $"took {watch.Elapsed}");
    }

    [Fact]
    public async Task Every_request_round_trips_with_the_real_engine()
    {
        var exe = FindEngine();
        Assert.SkipWhen(exe is null, "otomachi-engine.exe is not built");
        var cancel = TestContext.Current.CancellationToken;
        using var dir = new TempDir();
        var pipe = $@"\\.\pipe\otomachi-test-{Guid.NewGuid():N}";
        var start = new ProcessStartInfo(exe!) { CreateNoWindow = true, UseShellExecute = false };
        foreach (var argument in (string[])["--pipe", pipe, "--output-dir", dir.Path, "--config", Path.Combine(dir.Path, "config.toml"), "--simulated", "--no-hotkey"])
        {
            start.ArgumentList.Add(argument);
        }

        using var engine = Process.Start(start)!;
        try
        {
            var client = new EngineClient(pipe);
            var status = await WaitForAsync(client, s => s.IsRecording && s.BufferUsagePercent > 0, cancel);
            Assert.Equal("Capturing", status.State);

            var config = await client.GetConfigAsync();
            Assert.Equal(dir.Path, config.OutputPath, ignoreCase: true);
            Assert.True(config.TargetFps > 0);

            Assert.NotEmpty(await client.GetSourcesAsync());
            Assert.NotNull(await client.GetEncodersAsync());
            Assert.NotNull(await client.GetAudioDevicesAsync());
            Assert.False(string.IsNullOrEmpty((await client.GetActiveSourceAsync()).SourceId));

            var updated = await client.UpdateSettingsAsync(new SettingsPatch { ReplayDurationSeconds = 30, QualityPreset = "rendimiento" });
            Assert.Equal(30, updated.ReplayDurationSeconds);
            Assert.Equal("rendimiento", (await client.GetConfigAsync()).QualityPreset);

            // An invalid value comes back as the engine's own message, and nothing changes.
            var error = await Assert.ThrowsAsync<EngineException>(() => client.UpdateSettingsAsync(new SettingsPatch { Fps = 17 }));
            Assert.IsNotType<EngineOfflineException>(error);
            Assert.Contains("fps", error.Message, StringComparison.OrdinalIgnoreCase);

            Assert.False((await client.StopCaptureAsync()).IsRecording);
            Assert.True((await client.StartReplayAsync()).IsRecording);
            await WaitForAsync(client, s => s.BufferUsagePercent > 0, cancel);

            var saved = await SaveWhenReadyAsync(client, cancel);
            Assert.False(string.IsNullOrEmpty(saved.ClipId));
            var after = await client.GetStatusAsync(cancel);
            Assert.Equal(1UL, after.ClipsSaved);
            Assert.Equal("ui", after.LastClip?.Source);

            // The C# library reads what the Rust engine wrote.
            var library = new ClipLibrary(Path.Combine(dir.Path, "clips.db"));
            var clip = Assert.Single(await library.ListAsync());
            Assert.Equal(saved.ClipId, clip.Id);
            Assert.NotNull(library.ResolveFile(clip));
            Assert.NotEmpty((await library.DeleteAsync(clip.Id)).Removed);

            await client.ShutdownAsync();
            Assert.True(engine.WaitForExit(TimeSpan.FromSeconds(15)));
        }
        finally
        {
            if (!engine.HasExited)
            {
                engine.Kill();
            }
        }
    }

    /// <summary>Right after a restart the buffer has no keyframe yet; the engine says to try again.</summary>
    private static async Task<SavedReplay> SaveWhenReadyAsync(EngineClient client, CancellationToken cancel)
    {
        var watch = Stopwatch.StartNew();
        while (true)
        {
            try
            {
                return await client.SaveReplayAsync("contract", 10, "ui");
            }
            catch (EngineException e) when (e.EngineMessage.Contains("keyframe", StringComparison.Ordinal) && watch.Elapsed < TimeSpan.FromSeconds(15))
            {
                await Task.Delay(300, cancel);
            }
        }
    }

    private static async Task<EngineStatus> WaitForAsync(EngineClient client, Func<EngineStatus, bool> done, CancellationToken cancel)
    {
        var watch = Stopwatch.StartNew();
        while (true)
        {
            try
            {
                var status = await client.GetStatusAsync(cancel);
                if (done(status))
                {
                    return status;
                }
            }
            catch (EngineOfflineException) when (watch.Elapsed < TimeSpan.FromSeconds(20))
            {
                // Still starting.
            }

            Assert.True(watch.Elapsed < TimeSpan.FromSeconds(30), "the engine did not reach the expected state");
            await Task.Delay(200, cancel);
        }
    }
}
