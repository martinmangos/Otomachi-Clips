using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Services;
using OtomachiClips.Core.Engine;

namespace OtomachiClips.App.Pages.Settings;

/// <summary>
/// Sends the engine settings the user changes, shows the result next to each control and redraws from
/// the engine's values, which is also how a rejected change reverts.
/// </summary>
internal sealed class EngineEditor(AppServices services, CardFeedback feedback, RenderGuard rendering)
{
    public async Task ApplyAsync(Control control, Func<Task> change, string working = "Guardando…")
    {
        feedback.Say(control, working, FeedbackResult.Working);
        try
        {
            await change();
            feedback.Say(control, "Guardado", FeedbackResult.Saved);
        }
        catch (EngineException e)
        {
            feedback.Say(control, e.Message, FeedbackResult.Error);
        }

        await services.Monitor.ReloadConfigAsync();
    }

    public Task PatchAsync(Control control, SettingsPatch patch) =>
        ApplyAsync(control, async () => services.Monitor.Apply(await services.Engine.UpdateSettingsAsync(patch)));

    /// <summary>A change the user made (not one drawn by code), with its patch, if any.</summary>
    public Task PatchIfUserAsync(Control control, SettingsPatch? patch) =>
        !rendering.Active && patch is not null ? PatchAsync(control, patch) : Task.CompletedTask;

    /// <summary>The quality and format cards.</summary>
    public void Watch(ChoiceList quality, ChoiceList format)
    {
        quality.Picked += async preset => await PatchAsync(quality, new SettingsPatch { QualityPreset = preset });
        format.Picked += async codec => await PatchAsync(format, new SettingsPatch { Codec = codec });
    }

    public Task ReplayAsync(ToggleSwitch toggle) =>
        rendering.Active ? Task.CompletedTask : ApplyAsync(toggle, () => services.SetReplayAsync(toggle.IsOn));

    /// <summary>A combo whose value is a whole number, such as seconds or frames per second.</summary>
    public Task NumberAsync(ComboBox box, Func<int, SettingsPatch> patch) =>
        PatchIfUserAsync(box, int.TryParse(ComboOptions.Selected(box), out var value) ? patch(value) : null);

    public Task TextAsync(ComboBox box, Func<string, SettingsPatch> patch) =>
        PatchIfUserAsync(box, ComboOptions.Selected(box) is { } value ? patch(value) : null);

    /// <summary>False when the value is not a bitrate, so the caller can redraw the old one.</summary>
    public async Task<bool> BitrateAsync(NumberBox box, double megabits)
    {
        if (rendering.Active)
        {
            return true;
        }

        if (double.IsNaN(megabits) || megabits < 1)
        {
            feedback.Say(box, "El mínimo es 1.", FeedbackResult.Error);
            return false;
        }

        await PatchAsync(box, new SettingsPatch { BitrateKbps = (int)Math.Round(megabits * 1000) });
        return true;
    }
}
