namespace OtomachiClips.Core.Engine;

/// <summary>
/// On a PC with two GPUs the recorder does not answer for a moment while it moves to the other one
/// (ADR-053): a few unanswered polls are not yet a recorder that is gone.
/// </summary>
public sealed class HandoverGrace
{
    private const int Tolerated = 3;
    private int _missed;

    public void Answered() => _missed = 0;

    /// <summary>Notes a poll without an answer; true when the recorder is to be shown as gone.</summary>
    public bool Gone(EngineStatus? last) => ++_missed > (last?.CaptureGpu is null ? 0 : Tolerated);

    /// <summary>Whether the recorder moved to another GPU, which may encode other things.</summary>
    public static bool Moved(EngineStatus? before, EngineStatus now) =>
        before?.CaptureGpu is { } old && now.CaptureGpu?.Name != old.Name;
}
