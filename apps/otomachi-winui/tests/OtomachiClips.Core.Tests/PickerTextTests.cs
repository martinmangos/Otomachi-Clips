using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.Core.Tests;

public sealed class PickerTextTests
{
    [Fact]
    public void Screens_say_which_one_they_are()
    {
        var laptop = new CaptureSource("monitor:0", "Pantalla 1", "Monitor", [1920, 1200], Primary: true, Internal: true);
        var external = new CaptureSource("monitor:1", "Pantalla 2", "Monitor", [2560, 1440], Model: "DELL U2723");
        var panel = laptop with { Model = "XY160ABC-NX4" };

        Assert.Equal(
            new SourceText("Pantalla 1", "Principal · 1920×1200 · Pantalla integrada"),
            SourceCatalog.Describe(laptop, null));
        Assert.Equal("2560×1440 · DELL U2723", SourceCatalog.Describe(external, null).Subtitle);
        Assert.EndsWith("Pantalla integrada", SourceCatalog.Describe(panel, null).Subtitle);
    }

    [Fact]
    public void Programs_show_their_name_and_their_window()
    {
        var game = new CaptureSource("process:game.exe", "Level 3 — Game", "Window", null, AppPath: @"C:\g\game.exe");

        Assert.Equal(new SourceText("My Game", "Level 3 — Game"), SourceCatalog.Describe(game, "My Game"));
        Assert.Equal("Game", SourceCatalog.Describe(game, null).Title);
        Assert.Equal("Abierto ahora", SourceCatalog.Describe(game with { Name = "my game" }, "My Game").Subtitle);
    }

    [Fact]
    public void The_configured_source_is_named_even_when_it_is_gone()
    {
        CaptureSource[] sources = [new("monitor:0", "Pantalla 1", "Monitor", null)];
        SourceText Of(string? id) => SourceCatalog.DescribeId(id, sources, _ => null);

        Assert.Equal(SourceCatalog.AutoTitle, Of("auto").Title);
        Assert.Equal("Pantalla 1", Of("monitor:0").Title);
        Assert.Equal(new SourceText("Valorant", "Está cerrado: se grabará cuando lo abras"), Of("process:valorant.exe"));
        Assert.Equal("No disponible", Of("monitor:4").Title);
        Assert.Equal("Sin elegir", Of("").Title);
    }

    [Fact]
    public void The_main_screen_says_which_one_it_is_now()
    {
        CaptureSource[] sources =
        [
            new("monitor:0", "Pantalla 1", "Monitor", [1920, 1200], Internal: true),
            new("monitor:1", "Pantalla 2", "Monitor", [2560, 1440], Primary: true, Model: "DELL U2723"),
        ];

        var now = SourceCatalog.DescribeId("primary", sources, _ => null);

        Assert.Equal(new SourceText("Pantalla principal", "Ahora: Pantalla 2 · 2560×1440 · DELL U2723"), now);
        Assert.Equal("La que tengas como principal en Windows", SourceCatalog.DescribeId("primary", [], _ => null).Subtitle);
    }

    [Fact]
    public void Quality_cards_say_how_big_a_clip_is()
    {
        var cards = Choices.Quality(60);

        Assert.Equal(["rendimiento", "equilibrado", "alta", "personalizado"], cards.Select(c => c.Value));
        Assert.Equal("Recomendada", cards[1].Tag);
        Assert.EndsWith("unos 120 MB por clip de 1 min", cards[1].Description);
        Assert.Equal("unos 15 MB por clip de 15 s", Choices.ClipSize(8_000, 15));
        Assert.Equal("Máxima", Choices.QualityName("alta"));
        Assert.Equal("Personalizada", Choices.QualityName(null));
    }

    [Fact]
    public void Formats_say_what_was_measured_without_encoder_names()
    {
        EncoderEntry[] measured =
        [
            new("h264", "Vendor H.264 Encoder MFT", true, "ready", 320),
            new("hevc", "Vendor HEVC Encoder MFT", false, "unavailable"),
            new("av1", "Vendor AV1 Encoder MFT", true, "slow", 33),
        ];

        var cards = Choices.Formats("h264", measured);

        Assert.Equal(["h264", "hevc", "av1"], cards.Select(c => c.Value));
        Assert.Equal(("Recomendado", true), (cards[0].Tag, cards[0].Enabled));
        Assert.Equal(("No funciona en este equipo.", false), (cards[1].Description, cards[1].Enabled));
        Assert.Equal("Lento aquí", cards[2].Tag);
        Assert.Contains("33 FPS", cards[2].Description);
        Assert.DoesNotContain(cards, c => (c.Title + c.Description).Contains("MFT", StringComparison.Ordinal));
    }

    [Fact]
    public void Formats_without_hardware_are_hidden_unless_configured()
    {
        EncoderEntry[] onlyH264 = [new("h264", "A", true, "testing")];

        Assert.Equal("Comprobando…", Assert.Single(Choices.Formats("h264", onlyH264)).Tag);
        var configured = Choices.Formats("av1", onlyH264)[1];
        Assert.Equal(("Tu tarjeta gráfica no lo admite.", false), (configured.Description, configured.Enabled));
        Assert.Equal("Comprobando tu equipo…", Assert.Single(Choices.Formats("h264", [])).Description);
    }

    [Fact]
    public void Home_speaks_in_seconds_and_keys()
    {
        var status = new EngineStatus { IsRecording = true, Fps = 60, ReplayDurationSeconds = 60, BufferUsagePercent = 43 };

        Assert.Equal("Instant Replay activado", HomeText.Headline(status));
        Assert.Equal("La grabación no está disponible", HomeText.Headline(null));
        Assert.Equal((40.0, "En memoria: 24 s de 1 min"), HomeText.Memory(status));
        Assert.Equal("Listo para guardar: 1 min completos", HomeText.Memory(status with { BufferUsagePercent = 99.5 }).Text);
        Assert.Equal("60 FPS · Calidad equilibrada", HomeText.Quality(status, new EngineConfig { QualityPreset = "equilibrado" }));
        Assert.Equal(["Ctrl", "Mayús", "F9"], HomeText.Keys("Ctrl+Shift+F9"));
        Assert.Empty(HomeText.Keys(null));
    }

    [Fact]
    public void A_custom_configured_value_stays_selectable()
    {
        Assert.Equal(["15", "30", "45", "60"], SettingsOptions.Durations(45).Select(o => o.Value));
        Assert.Equal(["30", "60", "120"], SettingsOptions.FrameRates(60).Select(o => o.Value));
    }
}
