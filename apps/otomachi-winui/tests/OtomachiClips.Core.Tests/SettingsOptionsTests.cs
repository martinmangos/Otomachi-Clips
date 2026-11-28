using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.Core.Tests;

public sealed class SettingsOptionsTests
{
    [Fact]
    public void Codecs_name_the_first_hardware_encoder_and_keep_the_configured_one()
    {
        EncoderEntry[] encoders =
        [
            new("h264", "IntelÂ® Quick Sync", true, "untested"),
            new("h264", "NVIDIA H.264 Encoder MFT", true, "untested"),
            new("av1", "H264 software", false, "untested"),
        ];

        var options = SettingsOptions.Codecs("hevc", encoders);

        Assert.Equal(["h264", "hevc"], options.Select(o => o.Value));
        Assert.EndsWith("Intel® Quick Sync", options[0].Label);
        Assert.EndsWith("sin encoder hardware", options[1].Label);
        Assert.EndsWith("detectando…", Assert.Single(SettingsOptions.Codecs("h264", [])).Label);
    }

    [Fact]
    public void Codecs_say_what_was_measured_on_this_pc()
    {
        EncoderEntry[] measured =
        [
            new("h264", "Encoder A", true, "ready", 320),
            new("hevc", "Encoder B", false, "unavailable"),
            new("av1", "Encoder C", true, "slow", 33),
        ];

        var offered = SettingsOptions.Codecs("h264", measured);
        var configured = SettingsOptions.Codecs("hevc", measured);

        Assert.Equal(["h264", "av1"], offered.Select(o => o.Value));
        Assert.Equal("H.264 — Encoder A", offered[0].Label);
        Assert.Equal("AV1 — lento: 33 FPS a 1080p · Encoder C", offered[1].Label);
        Assert.Equal("HEVC (H.265) — no funciona en este equipo", configured[1].Label);
        var testing = SettingsOptions.Codecs("h264", [new("h264", "Encoder A", true, "testing")]);
        Assert.Equal("H.264 — comprobando… · Encoder A", Assert.Single(testing).Label);
    }

    [Fact]
    public void Screens_list_windows_only_when_asked()
    {
        CaptureSource[] sources =
        [
            new("process:game.exe", "Game", "Window", null),
            new("monitor:0", "Pantalla 1", "Monitor", [1920, 1080]),
        ];

        var monitors = SettingsOptions.Screens(sources, showWindows: false);
        var all = SettingsOptions.Screens(sources, showWindows: true);

        Assert.Equal(["monitor:0", Format.AutoSourceId], monitors.Select(o => o.Value));
        Assert.Equal("Pantalla 1 · 1920×1080", monitors[0].Label);
        Assert.Equal(("process:game.exe", "Ventana: Game"), all[^1]);
    }

    [Fact]
    public void A_custom_configured_value_stays_selectable()
    {
        Assert.Equal(["15", "30", "45", "60"], SettingsOptions.Durations(45).Select(o => o.Value));
        Assert.Equal(["30", "60", "120"], SettingsOptions.FrameRates(60).Select(o => o.Value));
    }
}
