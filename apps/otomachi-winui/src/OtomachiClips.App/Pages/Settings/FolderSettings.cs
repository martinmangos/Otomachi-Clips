using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Windows.Storage.Pickers;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Shell;
using OtomachiClips.Core;

namespace OtomachiClips.App.Pages.Settings;

/// <summary>Choosing and opening the clips folder.</summary>
internal sealed class FolderSettings(Button change, CardFeedback feedback, Func<Control, string, Task> apply)
{
    public async Task ChooseAsync(XamlRoot root)
    {
        feedback.Say(change, "", FeedbackResult.Working);
        try
        {
            var picker = new FolderPicker(root.ContentIslandEnvironment.AppWindowId);
            if (await picker.PickSingleFolderAsync() is { } folder)
            {
                await apply(change, folder.Path);
            }
        }
        catch (System.Runtime.InteropServices.COMException e)
        {
            Log.Warn($"selector de carpeta: {e.Message}");
            feedback.Say(change, e.Message, FeedbackResult.Error);
        }
    }

    public void Open(string folder)
    {
        try
        {
            Explorer.OpenFolder(folder);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or System.ComponentModel.Win32Exception)
        {
            feedback.Say(change, e.Message, FeedbackResult.Error);
        }
    }
}
