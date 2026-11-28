using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Controls;
using OtomachiClips.Core.Settings;
using OtomachiClips.Core.Upload;

namespace OtomachiClips.App.Pages.Settings;

internal sealed record UploadControls(TextBox Host, PasswordBox Key, ToggleSwitch Auto, Button Test);

/// <summary>The Media Host used to share clips.</summary>
internal sealed class UploadSettings(
    UploadControls controls,
    CardFeedback feedback,
    PrefsEditor prefs,
    Func<MediaHostClient> client)
{
    private string TypedHost => controls.Host.Text.Trim().TrimEnd('/');

    private string TypedKey => controls.Key.Password.Trim();

    public void Render(UiPrefs stored)
    {
        controls.Host.Text = stored.UploadHost;
        controls.Key.Password = ""; // the stored key is never shown
        controls.Key.PlaceholderText = stored.UploadApiKey.Length > 0 ? "•••••••• (guardada)" : "Pega aquí tu clave";
        controls.Auto.IsOn = stored.UploadAuto;
    }

    public bool Save(Control control)
    {
        var (host, key, auto) = (TypedHost, TypedKey, controls.Auto.IsOn);
        var saved = prefs.Save(control, stored =>
        {
            stored.UploadHost = host;
            if (key.Length > 0)
            {
                stored.UploadApiKey = key; // empty keeps the stored one
            }

            stored.UploadAuto = auto;
        });
        if (saved)
        {
            prefs.Render();
        }

        return saved;
    }

    /// <summary>Saves when leaving a text box that changed something.</summary>
    public void SaveIfEdited(Control control)
    {
        if (TypedHost != prefs.Load().UploadHost || TypedKey.Length > 0)
        {
            Save(control);
        }
    }

    public async Task TestAsync()
    {
        var button = controls.Test;
        if (!Save(button))
        {
            return;
        }

        var stored = prefs.Load();
        feedback.Say(button, "Probando…", FeedbackResult.Working);
        button.IsEnabled = false;
        try
        {
            var answer = await client().TestConnectionAsync(stored.UploadHost, stored.UploadApiKey);
            feedback.Say(button, answer, FeedbackResult.Working);
        }
        catch (UploadException e)
        {
            feedback.Say(button, e.Message, FeedbackResult.Error);
        }
        finally
        {
            button.IsEnabled = true;
        }
    }
}
