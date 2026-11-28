using System.Buffers.Binary;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Notifications;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Presentation;
using OtomachiClips.Core.Settings;
using OtomachiClips.Core.Sounds;

namespace OtomachiClips.Core.Tests;

public sealed class PrefsTests
{
    [Fact]
    public void Defaults_are_on_and_old_files_still_load()
    {
        var prefs = UiPrefs.Parse("overlay=false\r\nsound=true\r\n");

        Assert.False(prefs.Overlay);
        Assert.True(prefs.Sound);
        Assert.Equal(45, prefs.SoundVolume);
        Assert.False(prefs.UploadAuto);
        Assert.False(prefs.UploadConfigured);
    }

    [Theory]
    [InlineData("abc", 45)]
    [InlineData("250", 100)]
    [InlineData("999", 45)]
    [InlineData("0", 0)]
    public void Volume_is_validated(string value, int expected) =>
        Assert.Equal(expected, UiPrefs.Parse($"sound_volume={value}\n").SoundVolume);

    [Fact]
    public void Round_trips_in_the_legacy_prefs_format()
    {
        using var dir = new TempDir();
        var path = Path.Combine(dir.Path, "ui-prefs.txt");
        new UiPrefs
        {
            Overlay = false,
            SoundVolume = 80,
            UploadHost = "https://host.example\nupload_auto=true",
            UploadApiKey = "mh_secret",
        }.Save(path);

        Assert.Equal(
            "overlay=false\nsound=true\nsound_volume=80\nupload_host=https://host.exampleupload_auto=true\nupload_api_key=mh_secret\nupload_auto=false\n",
            File.ReadAllText(path));
        var loaded = UiPrefs.Load(path);
        Assert.False(loaded.UploadAuto); // the pasted newline injected nothing
        Assert.DoesNotContain("mh_secret", loaded.ToString());
    }
}

public sealed class SaveTrackerTests
{
    private static EngineStatus Status(ulong saved, string? error = null) => new()
    {
        Fps = 60,
        ReplayDurationSeconds = 120,
        ClipsSaved = saved,
        LastClip = new LastClip("a", "a.mp4", 120.2, "hotkey"),
        LastSaveError = error,
    };

    [Fact]
    public void First_status_only_initializes()
    {
        var tracker = new SaveTracker();

        Assert.Null(tracker.Observe(Status(5, "old")));
        Assert.Null(tracker.Observe(Status(5, "old")));
    }

    [Fact]
    public void A_higher_counter_announces_the_clip()
    {
        var tracker = new SaveTracker();
        tracker.Observe(Status(1));

        Assert.Equal(new Notice(NoticeKind.Ok, "Clip guardado", "Últimos 2 min · 60 fps"), tracker.Observe(Status(2)));
    }

    [Fact]
    public void A_new_error_is_shown_once()
    {
        var tracker = new SaveTracker();
        tracker.Observe(Status(1));

        Assert.Equal(new Notice(NoticeKind.Error, "No se pudo guardar", "buffer vacío"), tracker.Observe(Status(1, "buffer vacío")));
        Assert.Null(tracker.Observe(Status(1, "buffer vacío")));
    }

    [Fact]
    public void Reset_and_engine_restart_do_not_trigger()
    {
        var tracker = new SaveTracker();
        tracker.Observe(Status(7));
        tracker.Reset();

        Assert.Null(tracker.Observe(Status(0)));
        tracker.Observe(Status(9));
        Assert.Null(tracker.Observe(Status(0)));
    }
}

public sealed class SoundTests
{
    private static byte[] Wav16(params short[] samples)
    {
        var wav = new byte[44 + samples.Length * 2];
        "RIFF"u8.CopyTo(wav);
        BinaryPrimitives.WriteInt32LittleEndian(wav.AsSpan(4), 36 + samples.Length * 2);
        "WAVEfmt "u8.CopyTo(wav.AsSpan(8));
        BinaryPrimitives.WriteInt32LittleEndian(wav.AsSpan(16), 16);
        BinaryPrimitives.WriteInt16LittleEndian(wav.AsSpan(20), 1);
        BinaryPrimitives.WriteInt16LittleEndian(wav.AsSpan(34), 16);
        "data"u8.CopyTo(wav.AsSpan(36));
        BinaryPrimitives.WriteInt32LittleEndian(wav.AsSpan(40), samples.Length * 2);
        for (var i = 0; i < samples.Length; i++)
        {
            BinaryPrimitives.WriteInt16LittleEndian(wav.AsSpan(44 + i * 2), samples[i]);
        }

        return wav;
    }

    [Fact]
    public void Scaling_halves_samples_and_keeps_the_header()
    {
        var source = Wav16(1000, -2000, short.MaxValue);

        var scaled = VoiceSounds.Scale(source, 50)!;

        Assert.Equal(source[..44], scaled[..44]);
        Assert.Equal(
            [500, -1000, 16384],
            Enumerable.Range(0, 3).Select(i => (int)BinaryPrimitives.ReadInt16LittleEndian(scaled.AsSpan(44 + i * 2))));
        Assert.All(VoiceSounds.Scale(source, 0)![44..], b => Assert.Equal(0, b));
        Assert.Null(VoiceSounds.Scale("nope"u8, 50));
    }

    [Fact]
    public void Voices_never_repeat_back_to_back_and_all_get_used()
    {
        var last = -1;
        var seen = new HashSet<int>();
        var random = new Random(7);
        for (var i = 0; i < 500; i++)
        {
            var index = VoiceSounds.Pick(last, 6, random.Next());
            Assert.InRange(index, 0, 5);
            Assert.NotEqual(last, index);
            seen.Add(last = index);
        }

        Assert.Equal(6, seen.Count);
    }

    [Fact]
    public void Results_map_to_voice_files_and_a_missing_one_is_silent()
    {
        Assert.Equal("no_space.wav", VoiceSounds.FileName(false, "No hay espacio en disco (D:)", 0));
        Assert.Equal("error.wav", VoiceSounds.FileName(false, "buffer vacío", 0));
        Assert.Equal("ok_3.wav", VoiceSounds.FileName(true, "", 2));
        using var dir = new TempDir();
        Assert.False(new VoiceSounds(dir.Path).PlayResult(true, "", 45));
    }
}

public sealed class PresentationTests
{
    [Theory]
    [InlineData(30, "30 s")]
    [InlineData(120, "2 min")]
    [InlineData(90, "1 min 30 s")]
    public void Durations_are_readable(int seconds, string expected) => Assert.Equal(expected, Format.Duration(seconds));

    [Fact]
    public void A_mis_encoded_registered_sign_is_fixed() =>
        Assert.Equal("Intel® Quick Sync", Format.EncoderName("IntelÂ® Quick Sync"));

    [Fact]
    public void Clock_and_size_formats()
    {
        Assert.Equal("0:54", Format.Clock(54.9));
        Assert.Equal("1:02:03", Format.Clock(3723));
        Assert.Equal("—", Format.Clock(double.NaN));
        Assert.Equal("512 B", Format.Bytes(512));
        Assert.Equal("3.3 MiB", Format.Bytes(3_456_202));
        Assert.Equal("clip-20261126-215320", Format.DefaultClipName(new DateTime(2026, 11, 26, 21, 53, 20)));
    }

    [Theory]
    [InlineData(100_000, 15, true, 187_800_000L)]
    [InlineData(100_000, 60, true, 751_200_000L)]
    [InlineData(100_000, 15, false, 187_500_000L)]
    public void Clip_size_estimate_follows_the_CBR_formula(int kbps, int seconds, bool audio, long expected) =>
        Assert.Equal(expected, Format.EstimatedClipBytes(kbps, seconds, audio));

    [Fact]
    public void Estimate_matches_the_measured_100_mbps_clip_within_one_percent()
    {
        const long measured = 187_869_770; // 15 s at 100 Mbps with audio
        var estimate = Format.EstimatedClipBytes(100_000, 15, true);

        Assert.InRange(Math.Abs(estimate - measured), 0, measured / 100);
    }

    [Fact]
    public void Sizes_use_decimal_units_and_a_decimal_comma()
    {
        Assert.Equal("≈ 188 MB", Format.EstimatedClipSize(Format.EstimatedClipBytes(100_000, 15, true)));
        Assert.Equal("≈ 750 MB", Format.EstimatedClipSize(Format.EstimatedClipBytes(100_000, 60, false)));
        Assert.Equal("≈ 1,2 GB", Format.EstimatedClipSize(1_200_000_000));
        Assert.Equal("≈ 500 B", Format.EstimatedClipSize(500));
        Assert.Equal("1,5", Format.Mbps(1_500));
    }

    [Fact]
    public void Quality_presets_have_the_engine_bitrates()
    {
        Assert.Equal(8_000, Format.PresetBitrateKbps("rendimiento"));
        Assert.Equal(16_000, Format.PresetBitrateKbps("equilibrado"));
        Assert.Equal(30_000, Format.PresetBitrateKbps("alta"));
        Assert.Equal(0, Format.PresetBitrateKbps("personalizado"));
    }

    [Fact]
    public void Sources_have_names_even_when_gone()
    {
        CaptureSource[] sources = [new("monitor:0", "Pantalla 1", "Monitor", [1920, 1200])];

        Assert.Equal("Pantalla 1", Format.SourceName("monitor:0", sources));
        Assert.Equal("Juego automático", Format.SourceName("auto", sources));
        Assert.Equal("Ventana: game.exe (cerrada)", Format.SourceName("process:game.exe", sources));
    }

    [Fact]
    public void Problems_cover_offline_errors_and_the_hotkey()
    {
        Assert.True(Format.Problems(null)[0].IsError);
        Assert.Empty(Format.Problems(new EngineStatus { Hotkey = "Ctrl+F9", HotkeyRegistered = true }));
        Assert.Equal(3, Format.Problems(new EngineStatus { LastSaveError = "x", Warning = "y", Hotkey = "Ctrl+F9" }).Count);
    }

    [Fact]
    public void Hotkeys_are_written_as_the_engine_expects()
    {
        Assert.Equal("F9", HotkeyCombo.KeyName(0x78));
        Assert.Equal("F24", HotkeyCombo.KeyName(0x87));
        Assert.Equal("A", HotkeyCombo.KeyName('A'));
        Assert.Null(HotkeyCombo.KeyName(0x20));
        Assert.True(HotkeyCombo.IsModifier(0xA2));
        Assert.Equal("Ctrl+Shift+F9", HotkeyCombo.Combine(true, false, true, false, "F9"));
    }
}

public sealed class PlatformTests
{
    [Fact]
    public void Autostart_round_trips_on_a_throwaway_value()
    {
        // Never touches the real "OtomachiClips" value.
        var name = "OtomachiClipsTest-" + Guid.NewGuid().ToString("N");
        var mine = new Autostart(@"C:\Apps\OtomachiClips.exe", name);
        var other = new Autostart(@"C:\Other\OtomachiClips.exe", name);
        try
        {
            Assert.False(mine.IsEnabled);
            mine.SetEnabled(true);
            Assert.True(mine.IsEnabled);
            Assert.False(other.IsEnabled);
        }
        finally
        {
            mine.SetEnabled(false);
        }

        Assert.False(mine.IsEnabled);
    }

    [Fact]
    public void Legacy_folders_move_only_when_the_new_one_is_missing()
    {
        using var dir = new TempDir();
        dir.File(@"old\config.toml");
        var old = Path.Combine(dir.Path, "old");
        var renamed = Path.Combine(dir.Path, "new");

        AppPaths.MigrateDirs([(old, renamed)]);
        Assert.True(File.Exists(Path.Combine(renamed, "config.toml")));

        dir.File(@"old\config.toml");
        AppPaths.MigrateDirs([(old, renamed)]);
        Assert.True(Directory.Exists(old));
    }
}
