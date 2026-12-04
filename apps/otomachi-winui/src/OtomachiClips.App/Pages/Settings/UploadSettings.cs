using Microsoft.UI.Xaml.Controls;
using OtomachiClips.Core.Settings;

namespace OtomachiClips.App.Pages.Settings;

internal sealed class UploadSettings(PasswordBox key, PrefsEditor prefs)
{
    public void Render(UiPrefs stored)
    {
        key.Password = "";
        key.PlaceholderText = stored.UploadConfigured ? "•••••••• (guardada)" : "Pega aquí tu clave";
    }

    public void SaveIfEdited()
    {
        var value = key.Password.Trim();
        if (value.Length > 0 && prefs.Save(key, stored => stored.UploadApiKey = value))
        {
            prefs.Render();
        }
    }
}
