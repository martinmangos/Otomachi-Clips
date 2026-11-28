using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.Core.Notifications;

public enum NoticeKind
{
    Ok,
    Error,

    /// <summary>In progress: stays up until another notice replaces it.</summary>
    Busy,
}

/// <param name="Percent">Busy notices only: 0-100 fills the bar, null leaves it indeterminate.</param>
public sealed record Notice(NoticeKind Kind, string Title, string Detail, int? Percent = null);

/// <summary>Turns consecutive engine statuses into "clip saved" and "save failed" notices.</summary>
public sealed class SaveTracker
{
    private (ulong Saved, string? Error)? _seen;

    /// <summary>Engine offline: the next status is a fresh start and must not trigger.</summary>
    public void Reset() => _seen = null;

    /// <summary>
    /// A notice when the save counter went up or a new save error appeared. The first status only
    /// initializes; an identical repeated error cannot be told apart from the previous one.
    /// </summary>
    public Notice? Observe(EngineStatus status)
    {
        var previous = _seen;
        _seen = (status.ClipsSaved, status.LastSaveError);
        if (previous is not { } before)
        {
            return null;
        }

        if (status.ClipsSaved > before.Saved)
        {
            var length = status.LastClip is { } clip
                ? (int)Math.Round(clip.DurationSeconds, MidpointRounding.AwayFromZero)
                : status.ReplayDurationSeconds;
            return new Notice(NoticeKind.Ok, "Clip guardado", $"Últimos {Format.Duration(length)} · {status.Fps} fps");
        }

        return status.LastSaveError is { } error && error != before.Error
            ? new Notice(NoticeKind.Error, "No se pudo guardar", error)
            : null;
    }
}
