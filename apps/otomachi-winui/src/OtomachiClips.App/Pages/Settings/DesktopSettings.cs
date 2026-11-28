using CommunityToolkit.WinUI.Controls;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Controls;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Settings;

namespace OtomachiClips.App.Pages.Settings;

internal sealed record DesktopControls(
    ToggleSwitch Autostart,
    ToggleSwitch Overlay,
    ToggleSwitch Sound,
    Slider Volume,
    SettingsCard VolumeCard,
    Button SoundTest);

/// <summary>Preferences of the dashboard itself: start with Windows, the save notice and its sound.</summary>
internal sealed class DesktopSettings(
    DesktopControls controls,
    CardFeedback feedback,
    PrefsEditor prefs,
    RenderGuard rendering,
    Autostart autostart)
{
    public void Render(UiPrefs stored)
    {
        controls.Overlay.IsOn = stored.Overlay;
        controls.Sound.IsOn = stored.Sound;
        controls.Volume.Value = stored.SoundVolume;
        controls.VolumeCard.IsEnabled = stored.Sound;
    }

    public void RenderAutostart()
    {
        try
        {
            var enabled = autostart.IsEnabled;
            rendering.Run(() => controls.Autostart.IsOn = enabled);
        }
        catch (Exception e) when (IsRegistryFailure(e))
        {
            feedback.Say(controls.Autostart, e.Message, FeedbackResult.Error);
        }
    }

    public void ToggleAutostart()
    {
        try
        {
            autostart.SetEnabled(controls.Autostart.IsOn);
            feedback.Say(controls.Autostart, "Guardado", FeedbackResult.Saved);
        }
        catch (Exception e) when (IsRegistryFailure(e))
        {
            feedback.Say(controls.Autostart, e.Message, FeedbackResult.Error);
        }

        RenderAutostart();
    }

    private static bool IsRegistryFailure(Exception e) =>
        e is UnauthorizedAccessException or System.Security.SecurityException or IOException;

    public void SaveToggles(Control changed)
    {
        var (overlay, sound) = (controls.Overlay.IsOn, controls.Sound.IsOn);
        controls.VolumeCard.IsEnabled = sound;
        prefs.Save(changed, stored =>
        {
            stored.Overlay = overlay;
            stored.Sound = sound;
        });
    }

    /// <summary>Dragging raises many changes: saves once the value settles.</summary>
    public async Task SaveVolumeAsync()
    {
        var value = controls.Volume.Value;
        await Task.Delay(350);
        if (controls.Volume.Value == value)
        {
            prefs.Save(controls.Volume, stored => stored.SoundVolume = (int)value);
        }
    }

    public void TestSound(Func<int, bool> play)
    {
        if (!play((int)controls.Volume.Value))
        {
            feedback.Say(controls.SoundTest, "No hay voces en la carpeta sounds.", FeedbackResult.Error);
        }
    }
}
