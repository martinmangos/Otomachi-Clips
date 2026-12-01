using System.Runtime.InteropServices;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Windows.Storage.Pickers;
using OtomachiClips.App.Services;
using OtomachiClips.App.Shell;
using OtomachiClips.Core;
using OtomachiClips.Core.Diagnostics;

namespace OtomachiClips.App.Pages.Settings;

/// <summary>
/// "Exportar diagnóstico": the user chooses where the report goes, then sees it there. Nothing sends
/// it (ADR-050).
/// </summary>
internal sealed class ReportExport(Button button, AppServices services)
{
    public async Task ExportAsync(XamlRoot root)
    {
        button.IsEnabled = false;
        try
        {
            var picker = new FileSavePicker(root.ContentIslandEnvironment.AppWindowId)
            {
                SuggestedFileName = $"OtomachiClips-diagnostico-{DateTime.Now:yyyy-MM-dd-HHmm}",
            };
            picker.FileTypeChoices.Add("Archivo ZIP", [".zip"]);
            if (await picker.PickSaveFileAsync() is not { } chosen)
            {
                return;
            }

            // Read on this thread: the monitor changes them here.
            var facts = new DiagnosticFacts(
                services.Updates.CurrentVersion, services.Monitor.Status, services.Monitor.Sources);
            var paths = services.Paths;
            var clips = services.ClipsFolder;
            await Task.Run(() => DiagnosticBundle.Write(
                chosen.Path, paths, clips, facts, new Redactor(DiagnosticBundle.PrivateValuesOfThisPc(paths, clips))));

            App.Window.ShowToast("Diagnóstico guardado");
            Explorer.Reveal(chosen.Path);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or COMException)
        {
            Log.Warn($"diagnóstico: {e.Message}");
            App.Window.ShowToast($"No se pudo crear el diagnóstico: {e.Message}", InfoBarSeverity.Error);
        }
        finally
        {
            button.IsEnabled = true;
        }
    }
}
