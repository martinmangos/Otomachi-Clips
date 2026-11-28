using CommunityToolkit.WinUI.Controls;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Services;

namespace OtomachiClips.App.Pages.Settings;

/// <summary>The version card and its update button.</summary>
internal sealed class UpdateCardView(SettingsCard card, Button button, Updates updates)
{
    public void Render()
    {
        var detail = updates.State switch
        {
            UpdateState.Checking => "Buscando actualizaciones…",
            UpdateState.UpToDate => "Es la última versión.",
            UpdateState.Ready => $"La {updates.ReadyVersion} está lista. Al instalarla se detiene el motor un momento.",
            UpdateState.Failed => "No se pudo buscar actualizaciones.",
            UpdateState.NotInstalled => "Sin instalar: las actualizaciones solo funcionan con el instalador.",
            _ => "",
        };
        card.Description = detail.Length > 0 ? $"{updates.CurrentVersion}. {detail}" : updates.CurrentVersion;
        button.Content = updates.State == UpdateState.Ready ? "Reiniciar y actualizar" : "Buscar actualizaciones";
        button.IsEnabled = updates.State is not (UpdateState.Checking or UpdateState.NotInstalled);
    }

    public async Task ClickAsync()
    {
        if (updates.State == UpdateState.Ready)
        {
            button.IsEnabled = false;
            await ((App)Application.Current).UpdateAndRestartAsync();
        }
        else
        {
            await updates.CheckAsync();
        }
    }
}
