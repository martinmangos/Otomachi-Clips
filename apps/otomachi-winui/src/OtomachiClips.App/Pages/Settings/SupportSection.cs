using CommunityToolkit.WinUI.Controls;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Services;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.Pages.Settings;

internal sealed record SupportControls(
    SettingsCard State, Button Shutdown, TextBlock Encoder, TextBlock Files, Button Report);

/// <summary>
/// What the settings offer when something fails: the report to send, what runs in the background,
/// with which encoder and where its files are.
/// </summary>
internal sealed class SupportSection(SupportControls controls, AppServices services)
{
    public void ShowFiles(AppPaths paths) =>
        controls.Files.Text = $"Configuración: {paths.ConfigPath}\nBiblioteca: {paths.DatabasePath}\nCanal: {paths.PipeName}";

    public void Render(EngineStatus? status)
    {
        controls.State.Description = status is null ? "Sin conexión" : Format.StateLabel(status.State);
        controls.Encoder.Text = status?.Encoder is { Length: > 0 } encoder ? Format.EncoderName(encoder) : "—";
        controls.Shutdown.IsEnabled = status is not null;
    }

    public Task ExportReportAsync(XamlRoot root) => new ReportExport(controls.Report, services).ExportAsync(root);

    public async Task ShutdownAsync()
    {
        var confirmed = await App.Window.ConfirmAsync(
            "¿Apagar la grabación?",
            "OtomachiClips dejará de grabar hasta que pulses «Reconectar».",
            "Apagar");
        if (!confirmed)
        {
            return;
        }

        try
        {
            await services.ShutdownEngineAsync();
            App.Window.ShowToast("Grabación apagada");
        }
        catch (EngineException e)
        {
            App.Window.ShowToast(e.Message, InfoBarSeverity.Error);
        }
    }
}
