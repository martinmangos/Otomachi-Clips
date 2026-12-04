using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Shell;
using OtomachiClips.App.ViewModels;
using OtomachiClips.Core;
using OtomachiClips.Core.Library;

namespace OtomachiClips.App.Controls;

/// <summary>What can be done with a clip, shared by the card, the keyboard and the player.</summary>
internal static class ClipActions
{
    public static void Fill(MenuFlyout menu, ClipItem? clip)
    {
        menu.Items.Clear();
        if (clip is null)
        {
            return;
        }

        menu.Items.Add(Item("Reproducir", "", () => Play(clip)));
        var shareIcon = clip.IsUploading ? "" : clip.IsUploaded ? "" : "";
        menu.Items.Add(Item(clip.ShareLabel, shareIcon, () => _ = ShareAsync(clip)));
        menu.Items.Add(Item("Mostrar en carpeta", "", () => Reveal(clip)));
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Item("Borrar", "", () => _ = DeleteAsync(clip)));
    }

    public static void Play(ClipItem clip) => App.Window.Navigate("player", clip.Record.Id);

    public static void Reveal(ClipItem clip)
    {
        try
        {
            Explorer.Reveal(clip.File ?? clip.Record.FilePath);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            App.Window.ShowToast(e.Message, InfoBarSeverity.Error);
        }
    }

    /// <summary>Copies the link of an uploaded clip, or uploads it first.</summary>
    public static async Task ShareAsync(ClipItem clip)
    {
        if (App.Services.Uploads.TryCancel(clip))
        {
            return;
        }

        var uploaded = clip.IsUploaded;
        try
        {
            var url = await App.Services.Uploads.ShareAsync(clip);
            App.Window.ShowToast(uploaded ? "Enlace copiado" : $"Enlace copiado: {url}");
        }
        catch (OperationCanceledException)
        {
            App.Window.ShowToast("Subida cancelada");
        }
        catch (Exception e)
        {
            Log.Warn($"subida: {e.Message}");
            App.Window.ShowToast($"No se pudo subir: {e.Message}", InfoBarSeverity.Error);
        }
    }

    /// <summary>Asks first. True when the clip was removed.</summary>
    /// <param name="beforeDelete">Releases anything that keeps the file open.</param>
    public static async Task<bool> DeleteAsync(ClipItem clip, Func<Task>? beforeDelete = null)
    {
        var confirmed = await App.Window.ConfirmAsync(
            "Borrar clip",
            $"Se borrará \"{clip.Name}\" de la biblioteca y sus ficheros del disco. No se puede deshacer.",
            "Borrar");
        if (!confirmed)
        {
            return false;
        }

        try
        {
            if (beforeDelete is not null)
            {
                await beforeDelete();
            }

            var report = await App.Services.Clips.DeleteAsync(clip);
            var kept = report.SkippedOutside.Count;
            var note = kept > 0 ? $" · {kept} fichero(s) fuera de la carpeta de clips no se tocaron" : "";
            App.Window.ShowToast($"Clip borrado ({report.Removed.Count} fichero(s)){note}");
            return true;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or ClipLibraryException)
        {
            Log.Warn($"borrado: {e.Message}");
            App.Window.ShowToast(e.Message, InfoBarSeverity.Error);
            return false;
        }
    }

    private static MenuFlyoutItem Item(string text, string glyph, Action action)
    {
        var item = new MenuFlyoutItem { Text = text, Icon = new FontIcon { Glyph = glyph } };
        item.Click += (_, _) => action();
        return item;
    }
}
