namespace OtomachiClips.App.Pages.Settings;

/// <summary>True while code (not the user) changes controls, so their events do nothing.</summary>
internal sealed class RenderGuard
{
    public bool Active { get; private set; }

    public void Run(Action draw)
    {
        var previous = Active;
        Active = true;
        try
        {
            draw();
        }
        finally
        {
            Active = previous;
        }
    }
}
