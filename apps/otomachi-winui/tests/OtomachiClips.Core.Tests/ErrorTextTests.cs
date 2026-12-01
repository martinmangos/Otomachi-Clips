using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.Core.Tests;

public class ErrorTextTests
{
    // The engine's own words, as a user saw them.
    private const string Away = "device lost or access lost: no visible window for process explorer.exe";

    private const string NoRoute =
        "feature not supported on this platform: no usable hardware H.264 encoder, and the software " +
        "encoder is disabled (last: NVIDIA H.264 Encoder MFT: Catastrophic failure (0x8000FFFF))";

    [Fact]
    public void A_program_without_a_window_is_named_and_what_to_do_said()
    {
        var rejected = ErrorText.Rejected(Away);
        var (isError, waiting) = ErrorText.Status(Away);

        Assert.Equal("Explorer", ErrorText.AwaitedProgram(Away));
        Assert.Contains("ventana de Explorer", rejected);
        Assert.Contains("ventana de Explorer", waiting);
        Assert.Contains("No se está grabando", waiting);
        Assert.False(isError);
        foreach (var jargon in new[] { "device lost", "process", ".exe" })
        {
            Assert.DoesNotContain(jargon, rejected + waiting);
        }
    }

    [Fact]
    public void The_home_page_shows_the_wait_as_a_warning()
    {
        var problems = Format.Problems(new EngineStatus { LastError = Away, Hotkey = "Ctrl+F9", HotkeyRegistered = true });

        var (isError, text) = Assert.Single(problems);
        Assert.False(isError);
        Assert.DoesNotContain("device lost", text);
    }

    [Fact]
    public void A_failed_encoder_is_said_without_names_or_codes()
    {
        var (isError, text) = ErrorText.Status(NoRoute);

        Assert.True(isError);
        Assert.Equal(text, ErrorText.Rejected(NoRoute));
        foreach (var jargon in new[] { "MFT", "0x8000FFFF", "H.264 encoder", "software" })
        {
            Assert.DoesNotContain(jargon, text);
        }
    }

    [Fact]
    public void Other_messages_pass_as_they_are()
    {
        Assert.Null(ErrorText.AwaitedProgram("hotkey is already in use"));
        Assert.Equal("hotkey is already in use", ErrorText.Rejected("hotkey is already in use"));
        Assert.Equal((true, "disk full"), ErrorText.Status("disk full"));
    }
}
