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

    // Saving a second after changing what is recorded, as a user did.
    private const string TooSoon =
        "replay buffer error: replay buffer is empty; start a capture session first";

    [Theory]
    [InlineData(TooSoon)]
    [InlineData("replay buffer error: no keyframe in the requested range yet; try again in a moment")]
    public void Saving_before_there_is_video_is_said_plainly(string message)
    {
        var text = ErrorText.Rejected(message);

        Assert.Contains("Todavía no hay video", text);
        foreach (var jargon in new[] { "buffer", "keyframe", "session" })
        {
            Assert.DoesNotContain(jargon, text);
        }
    }

    [Fact]
    public void That_error_goes_away_once_there_is_video()
    {
        var recording = new EngineStatus { IsRecording = true, LastSaveError = TooSoon, Hotkey = "Ctrl+F9", HotkeyRegistered = true };

        var (_, text) = Assert.Single(Format.Problems(recording));
        Assert.Contains("Todavía no hay video", text);
        Assert.Empty(Format.Problems(recording with { BufferUsagePercent = 27 }));
        // Recording off: there is still nothing, so it stays.
        Assert.Single(Format.Problems(recording with { IsRecording = false, BufferUsagePercent = 27 }));
        // Any other save error stays whatever the memory holds.
        Assert.Single(Format.Problems(recording with { BufferUsagePercent = 27, LastSaveError = "disk full" }));
    }

    [Fact]
    public void Saving_is_offered_only_with_video_in_memory()
    {
        var recording = new EngineStatus { IsRecording = true, BufferUsagePercent = 1 };

        Assert.True(HomeText.CanSave(recording));
        Assert.False(HomeText.CanSave(recording with { BufferUsagePercent = 0 }));
        Assert.False(HomeText.CanSave(recording with { IsRecording = false }));
        Assert.False(HomeText.CanSave(null));
    }

    [Fact]
    public void Other_messages_pass_as_they_are()
    {
        Assert.Null(ErrorText.AwaitedProgram("hotkey is already in use"));
        Assert.Equal("hotkey is already in use", ErrorText.Rejected("hotkey is already in use"));
        Assert.Equal((true, "disk full"), ErrorText.Status("disk full"));
    }
}
