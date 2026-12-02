using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.Core.Tests;

public class GpuChoiceTests
{
    private static EngineStatus On(string gpu, bool failed = false) => new()
    {
        CaptureGpu = new CaptureGpu(gpu, HighPerformance: false, HighPerformanceFailed: failed),
        Hotkey = "Ctrl+F9",
        HotkeyRegistered = true,
    };

    [Fact]
    public void With_one_GPU_a_silent_recorder_is_gone_at_once()
    {
        Assert.True(new HandoverGrace().Gone(new EngineStatus()));
        Assert.True(new HandoverGrace().Gone(null));
    }

    [Fact]
    public void With_two_a_move_between_them_is_waited_out()
    {
        var grace = new HandoverGrace();
        for (var poll = 0; poll < 3; poll++)
        {
            Assert.False(grace.Gone(On("A")));
        }

        Assert.True(grace.Gone(On("A")));
        grace.Answered();
        Assert.False(grace.Gone(On("A")));
    }

    [Fact]
    public void A_move_is_told_by_the_GPU_changing()
    {
        Assert.True(HandoverGrace.Moved(On("A"), On("B")));
        Assert.False(HandoverGrace.Moved(On("A"), On("A")));
        Assert.False(HandoverGrace.Moved(null, On("A")));
        Assert.False(HandoverGrace.Moved(new EngineStatus(), new EngineStatus()));
    }

    [Fact]
    public void A_failed_high_performance_GPU_is_a_warning_in_plain_words()
    {
        var (isError, text) = Assert.Single(Format.Problems(On("A", failed: true)));

        Assert.False(isError);
        Assert.Contains("alto rendimiento", text);
        Assert.Empty(Format.Problems(On("A")));
    }

    [Fact]
    public void A_recording_that_falls_behind_is_said_in_plain_words_with_what_to_try()
    {
        var status = new EngineStatus
        {
            Warning = "the recording falls behind: the GPU is too busy",
            Hotkey = "Ctrl+F9",
            HotkeyRegistered = true,
        };

        var (isError, text) = Assert.Single(Format.Problems(status));

        Assert.False(isError);
        Assert.Contains("Ligera", text);
        Assert.Contains("30 FPS", text);
        Assert.DoesNotContain("GPU", text);
        // Any other warning passes as it is.
        Assert.Equal("microphone unavailable", ErrorText.Warning("microphone unavailable"));
    }

    [Fact]
    public void The_choices_are_the_ones_the_engine_takes()
    {
        Assert.Equal(["auto", "power_saving", "high_performance"], GpuText.Choices.Select(c => c.Value));
        Assert.Contains("A", GpuText.Description(On("A").CaptureGpu!));
    }
}
