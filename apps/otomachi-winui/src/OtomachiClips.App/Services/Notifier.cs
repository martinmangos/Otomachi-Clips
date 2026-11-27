using OtomachiClips.App.Shell;
using OtomachiClips.Core;
using OtomachiClips.Core.Notifications;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Settings;
using OtomachiClips.Core.Sounds;

namespace OtomachiClips.App.Services;

/// <summary>The on-screen notice and the voice, each only when its preference is on.</summary>
public sealed class Notifier(AppPaths paths)
{
    private readonly VoiceSounds _voices = new(Path.Combine(AppContext.BaseDirectory, "sounds"));
    private NoticeWindow? _window;

    /// <summary>A save result: voice and notice.</summary>
    public void SaveResult(Notice notice)
    {
        var prefs = UiPrefs.Load(paths.UiPrefsPath);
        if (prefs.Sound)
        {
            _voices.PlayResult(notice.Kind == NoticeKind.Ok, notice.Detail, prefs.SoundVolume);
        }

        if (prefs.Overlay)
        {
            Show(notice);
        }
    }

    /// <summary>Upload progress and results: no sound, the save voice already played.</summary>
    public void Silent(Notice notice)
    {
        if (UiPrefs.Load(paths.UiPrefsPath).Overlay)
        {
            Show(notice);
        }
    }

    public bool TestSound(int volume) => _voices.PlayResult(true, "", volume);

    public void Close()
    {
        _window?.Close();
        _window = null;
    }

    private void Show(Notice notice)
    {
        try
        {
            // Created on first use: most sessions in the tray never need it before a save.
            _window ??= new NoticeWindow();
            _window.Present(notice);
        }
        catch (Exception e)
        {
            Log.Error("no se pudo mostrar el aviso", e);
        }
    }
}
