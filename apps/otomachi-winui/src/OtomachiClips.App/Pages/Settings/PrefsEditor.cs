using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Controls;
using OtomachiClips.Core.Settings;

namespace OtomachiClips.App.Pages.Settings;

/// <summary>Saving the dashboard's own preferences, with feedback.</summary>
internal sealed class PrefsEditor(string path, CardFeedback feedback, Action<UiPrefs> render)
{
    public UiPrefs Load() => UiPrefs.Load(path);

    /// <summary>Redraws the preference controls from the stored values.</summary>
    public void Render() => render(Load());

    /// <summary>False, with the stored values redrawn, when the file cannot be written.</summary>
    public bool Save(Control control, Action<UiPrefs> change)
    {
        try
        {
            var prefs = Load();
            change(prefs);
            prefs.Save(path);
            feedback.Say(control, "Guardado", FeedbackResult.Saved);
            return true;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            feedback.Say(control, e.Message, FeedbackResult.Error);
            Render();
            return false;
        }
    }
}
