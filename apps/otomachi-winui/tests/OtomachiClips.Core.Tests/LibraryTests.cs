using System.Diagnostics;
using Microsoft.Data.Sqlite;
using OtomachiClips.Core.Library;

namespace OtomachiClips.Core.Tests;

public sealed class LibraryTests
{
    // Same schema as crates/otomachi-storage (version 1).
    private static string CreateDatabase(string dir, int version = 1, params (string Id, string Path, long Created)[] clips)
    {
        var path = Path.Combine(dir, "clips.db");
        using var connection = new SqliteConnection($"Data Source={path};Pooling=False");
        connection.Open();
        using var command = connection.CreateCommand();
        command.CommandText = $"""
            CREATE TABLE clips (id TEXT PRIMARY KEY, start_timestamp INTEGER NOT NULL, end_timestamp INTEGER NOT NULL,
                file_path TEXT NOT NULL, resolution TEXT NOT NULL, fps INTEGER NOT NULL, bitrate_kbps INTEGER NOT NULL,
                quality_preset TEXT NOT NULL, created_at INTEGER NOT NULL);
            PRAGMA user_version = {version};
            """;
        command.ExecuteNonQuery();
        foreach (var clip in clips)
        {
            using var insert = connection.CreateCommand();
            insert.CommandText = "INSERT INTO clips VALUES ($id, 0, 1000, $path, '1920x1080', 60, 16000, 'Balanced', $created)";
            insert.Parameters.AddWithValue("$id", clip.Id);
            insert.Parameters.AddWithValue("$path", clip.Path);
            insert.Parameters.AddWithValue("$created", clip.Created);
            insert.ExecuteNonQuery();
        }

        return path;
    }

    [Fact]
    public async Task Missing_database_lists_nothing_and_is_not_created()
    {
        using var dir = new TempDir();
        var database = Path.Combine(dir.Path, "clips.db");

        Assert.Empty(await new ClipLibrary(database).ListAsync());
        Assert.False(File.Exists(database));
    }

    [Fact]
    public async Task Lists_newest_first()
    {
        using var dir = new TempDir();
        var database = CreateDatabase(dir.Path, 1, ("old", "a.mp4", 1), ("new", "b.mp4", 2));

        var clips = await new ClipLibrary(database).ListAsync();

        Assert.Equal(["new", "old"], clips.Select(c => c.Id));
    }

    [Fact]
    public async Task Rejects_a_newer_schema()
    {
        using var dir = new TempDir();
        var database = CreateDatabase(dir.Path, version: 2);

        await Assert.ThrowsAsync<ClipLibraryException>(() => new ClipLibrary(database).ListAsync());
    }

    [Fact]
    public async Task Delete_removes_row_and_every_clip_file_but_no_other()
    {
        using var dir = new TempDir();
        var mp4 = dir.File("100_a.mp4");
        var clip = dir.File("100_a.clip");
        var h264 = dir.File("100_a.h264");
        var thumbnail = dir.File("100_a.jpg");
        var other = dir.File("200_b.mp4");
        var database = CreateDatabase(dir.Path, 1, ("a", mp4, 1));
        var library = new ClipLibrary(database);

        var report = await library.DeleteAsync("a");

        Assert.Equal(4, report.Removed.Count);
        Assert.Empty(report.SkippedOutside);
        Assert.All(new[] { mp4, clip, h264, thumbnail }, path => Assert.False(File.Exists(path)));
        Assert.True(File.Exists(other));
        Assert.True(File.Exists(database));
        Assert.Empty(await library.ListAsync());
    }

    [Fact]
    public async Task Files_outside_the_clip_folders_are_never_touched()
    {
        using var library = new TempDir();
        using var outside = new TempDir();
        var foreign = outside.File("keep.mp4");
        var relative = Path.GetRelativePath(library.Path, foreign); // goes through ".."
        var database = CreateDatabase(library.Path, 1, ("abs", foreign, 1), ("rel", relative, 2));
        var clips = new ClipLibrary(database);

        foreach (var record in await clips.ListAsync())
        {
            Assert.Null(clips.ResolveFile(record));
        }

        Assert.Equal([foreign], (await clips.DeleteAsync("abs")).SkippedOutside.Select(Path.GetFullPath));
        Assert.Empty((await clips.DeleteAsync("rel")).Removed);
        Assert.True(File.Exists(foreign));
    }

    [Fact]
    public async Task The_configured_output_folder_is_allowed_but_a_relative_one_is_not()
    {
        using var library = new TempDir();
        using var output = new TempDir();
        var clip = output.File("x.mp4");
        var database = CreateDatabase(library.Path, 1, ("x", clip, 1));

        var without = new ClipLibrary(database);
        var record = (await without.ListAsync())[0];
        Assert.Null(without.ResolveFile(record));
        Assert.Single(new ClipLibrary(database, "relative\\folder").AllowedDirs);

        var with = new ClipLibrary(database, output.Path);
        Assert.NotNull(with.ResolveFile(record));
        Assert.Single((await with.DeleteAsync("x")).Removed);
        Assert.False(File.Exists(clip));
    }

    [Fact]
    public async Task A_junction_cannot_be_used_to_reach_outside()
    {
        using var library = new TempDir();
        using var outside = new TempDir();
        var foreign = outside.File("keep.mp4");
        var link = Path.Combine(library.Path, "link");
        var mklink = new ProcessStartInfo("cmd.exe", ["/c", "mklink", "/J", link, outside.Path])
        {
            CreateNoWindow = true,
            RedirectStandardOutput = true,
        };
        using (var process = Process.Start(mklink)!)
        {
            await process.WaitForExitAsync(TestContext.Current.CancellationToken);
            Assert.Equal(0, process.ExitCode);
        }

        try
        {
            var database = CreateDatabase(library.Path, 1, ("j", Path.Combine(link, "keep.mp4"), 1));
            var clips = new ClipLibrary(database);

            Assert.Null(clips.ResolveFile((await clips.ListAsync())[0]));
            Assert.Empty((await clips.DeleteAsync("j")).Removed);
            Assert.True(File.Exists(foreign));
        }
        finally
        {
            Directory.Delete(link); // removes the junction only
        }
    }

    [Fact]
    public async Task A_locked_file_keeps_the_row_for_a_retry()
    {
        using var dir = new TempDir();
        var mp4 = dir.File("a.mp4");
        var library = new ClipLibrary(CreateDatabase(dir.Path, 1, ("a", mp4, 1)));

        using (new FileStream(mp4, FileMode.Open, FileAccess.Read, FileShare.Read))
        {
            await Assert.ThrowsAnyAsync<IOException>(() => library.DeleteAsync("a"));
        }

        Assert.Single(await library.ListAsync());
        await library.DeleteAsync("a");
        Assert.Empty(await library.ListAsync());
    }

    [Fact]
    public void Only_clip_extensions_are_candidates()
    {
        Assert.Empty(ClipPaths.Candidates(@"C:\x\clips.db"));
        Assert.Empty(ClipPaths.Candidates(@"C:\x\notes.txt"));
        Assert.Equal(4, ClipPaths.Candidates(@"C:\x\a.mp4").Count);
    }

    [Theory]
    [InlineData("..stsd..hvc1..hvcC..", "hevc")]
    [InlineData("..stsd..av01..av1C..", "av1")]
    [InlineData("..stsd..avc1..avcC..", "h264")]
    [InlineData("nothing", null)]
    public void Codec_comes_from_the_sample_entry(string tail, string? expected) =>
        Assert.Equal(expected, CodecSniffer.FromTail(System.Text.Encoding.ASCII.GetBytes(tail)));
}
