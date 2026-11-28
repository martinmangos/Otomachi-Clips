using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Pages.Settings;
using OtomachiClips.App.Services;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;
using OtomachiClips.Core.Settings;

namespace OtomachiClips.App.Pages;

/// <summary>
/// Engine settings are drawn from the engine's config, which is also how a rejected change reverts.
/// Each control shows the result of its change next to it. The dashboard's own sections live in
/// <c>Pages/Settings</c>.
/// </summary>
public sealed partial class SettingsPage : Page
{
    private readonly CardFeedback _feedback = new();
    private readonly RenderGuard _rendering = new();
    private readonly HotkeyCapture _hotkey;
    private readonly PrefsEditor _prefs;
    private readonly DesktopSettings _desktop;
    private readonly UploadSettings _upload;
    private readonly UpdateCardView _updates;
    private readonly FolderSettings _folder;
    private readonly EngineValuesView _values;

    public SettingsPage()
    {
        // XAML initialization raises change events.
        _rendering.Run(InitializeComponent);
        _feedback.AddLabels(Content_, ControlsIn);
        _hotkey = new HotkeyCapture(HotkeyButton, _feedback, () => Monitor.Config?.Hotkey,
            combo => PatchAsync(HotkeyButton, new SettingsPatch { Hotkey = combo }));
        _prefs = new PrefsEditor(Services.Paths.UiPrefsPath, _feedback, RenderPrefs);
        _desktop = CreateDesktopSettings();
        _upload = CreateUploadSettings();
        _values = CreateValuesView();
        _updates = new UpdateCardView(UpdateCard, UpdateButton, Services.Updates);
        _folder = new FolderSettings(FolderChange, _feedback,
            (control, folder) => PatchAsync(control, new SettingsPatch { OutputDir = folder }));

        Loaded += OnLoaded;
        Unloaded += (_, _) =>
        {
            Monitor.ConfigChanged -= RenderConfig;
            Monitor.Changed -= RenderEngineState;
            Services.Updates.Changed -= _updates.Render;
        };
    }

    private DesktopSettings CreateDesktopSettings() => new(
        new DesktopControls(StartWithWindows, Overlay, SaveSound, Volume, VolumeCard, SoundTest),
        _feedback, _prefs, _rendering, Services.Autostart);

    private UploadSettings CreateUploadSettings() => new(
        new UploadControls(UploadHost, UploadKey, UploadAuto, UploadTest),
        _feedback, _prefs, () => Services.Uploads.Client);

    private EngineValuesView CreateValuesView() => new(
        new VideoControls(Quality, FpsCard, BitrateCard, Fps, Bitrate, Resolution, Codec, Screen, ShowWindows),
        new RecordingControls(ReplayToggle, Duration, SystemAudio, Mic, MicDevice, FolderCard),
        Monitor);

    private static AppServices Services => App.Services;

    private static EngineMonitor Monitor => App.Services.Monitor;

    private void OnLoaded(object sender, RoutedEventArgs e)
    {
        Monitor.ConfigChanged += RenderConfig;
        Monitor.Changed += RenderEngineState;
        Services.Updates.Changed += _updates.Render;
        _updates.Render();
        InfoPipe.Text = Services.Paths.PipeName;
        InfoDatabase.Text = Services.Paths.DatabasePath;
        InfoConfig.Text = Services.Paths.ConfigPath;
        _prefs.Render();
        _desktop.RenderAutostart();
        RenderConfig();
        RenderEngineState();
        if (Monitor.Online)
        {
            _ = Monitor.ReloadCatalogAsync(); // windows and devices change often
        }
    }

    /// <summary>The controls of a card, told apart by reference: no type checks on XAML objects.</summary>
    private Control[] ControlsIn(FrameworkElement content)
    {
        if (ReferenceEquals(content, FolderButtons))
        {
            return [FolderChange, FolderReset];
        }

        if (ReferenceEquals(content, VolumeRow))
        {
            return [Volume, SoundTest];
        }

        Control[] single =
        [
            ReplayToggle, Duration, HotkeyButton, Quality, Fps, Bitrate, Resolution, Codec, Screen, ShowWindows,
            SystemAudio, Mic, MicDevice, StartWithWindows, Overlay, SaveSound, UploadHost, UploadKey, UploadAuto, UploadTest, ShutdownButton,
        ];
        return [.. single.Where(control => ReferenceEquals(control, content))];
    }

    // ── Rendering ───────────────────────────────────────────────

    private void RenderEngineState()
    {
        var status = Monitor.Status;
        EngineStateCard.Description = status is null ? "Sin conexión" : Format.StateLabel(status.State);
        ShutdownButton.IsEnabled = status is not null;
        var online = status is not null;
        Control[] engineControls =
        [
            ReplayToggle, Duration, HotkeyButton, Quality, Fps, Bitrate, Resolution, ShowWindows, SystemAudio, Mic,
            FolderChange, FolderReset,
        ];
        foreach (var control in engineControls)
        {
            control.IsEnabled = online;
        }

        Codec.IsEnabled = online && Codec.Items.Count > 0;
        Screen.IsEnabled = online && Screen.Items.Count > 0;
        MicDevice.IsEnabled = online && Mic.IsOn;
    }

    private void RenderConfig()
    {
        if (Monitor.Config is not { } config)
        {
            return;
        }

        _rendering.Run(() =>
        {
            _values.Render(config);
            _hotkey.ShowConfigured();
        });
        RenderEngineState();
    }

    private void RenderPrefs(UiPrefs prefs) => _rendering.Run(() =>
    {
        _desktop.Render(prefs);
        _upload.Render(prefs);
    });

    // ── Engine settings ─────────────────────────────────────────

    /// <summary>Sends one change and then redraws from the engine's values.</summary>
    private async Task ApplyAsync(Control control, Func<Task> change, string working = "Guardando…")
    {
        _feedback.Say(control, working, FeedbackResult.Working);
        try
        {
            await change();
            _feedback.Say(control, "Guardado", FeedbackResult.Saved);
        }
        catch (EngineException e)
        {
            _feedback.Say(control, e.Message, FeedbackResult.Error);
        }

        await Monitor.ReloadConfigAsync();
    }

    private Task PatchAsync(Control control, SettingsPatch patch) =>
        ApplyAsync(control, async () => Monitor.Apply(await Services.Engine.UpdateSettingsAsync(patch)));

    /// <summary>A change the user made (not one drawn by code), with its patch, if any.</summary>
    private async Task PatchIfUserAsync(Control control, SettingsPatch? patch)
    {
        if (!_rendering.Active && patch is not null)
        {
            await PatchAsync(control, patch);
        }
    }

    private async void OnReplayToggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering.Active)
        {
            await ApplyAsync(ReplayToggle, () => Services.SetReplayAsync(ReplayToggle.IsOn));
        }
    }

    private async void OnDurationChanged(object sender, SelectionChangedEventArgs e) =>
        await PatchIfUserAsync(Duration, int.TryParse(ComboOptions.Selected(Duration), out var seconds)
            ? new SettingsPatch { ReplayDurationSeconds = seconds }
            : null);

    private async void OnQualityChanged(object sender, SelectionChangedEventArgs e) =>
        await PatchIfUserAsync(Quality, ComboOptions.Selected(Quality) is { } preset
            ? new SettingsPatch { QualityPreset = preset }
            : null);

    private async void OnFpsChanged(object sender, SelectionChangedEventArgs e) =>
        await PatchIfUserAsync(Fps, int.TryParse(ComboOptions.Selected(Fps), out var fps)
            ? new SettingsPatch { Fps = fps }
            : null);

    private async void OnBitrateChanged(NumberBox sender, NumberBoxValueChangedEventArgs args)
    {
        if (_rendering.Active)
        {
            return;
        }

        if (double.IsNaN(args.NewValue) || args.NewValue < 1)
        {
            _feedback.Say(Bitrate, "Mínimo 1 Mbps.", FeedbackResult.Error);
            RenderConfig();
            return;
        }

        await PatchAsync(Bitrate, new SettingsPatch { BitrateKbps = (int)Math.Round(args.NewValue * 1000) });
    }

    private async void OnResolutionChanged(object sender, SelectionChangedEventArgs e) =>
        await PatchIfUserAsync(Resolution, ComboOptions.Selected(Resolution) is { } resolution
            ? new SettingsPatch { OutputResolution = resolution }
            : null);

    private async void OnCodecChanged(object sender, SelectionChangedEventArgs e) =>
        await PatchIfUserAsync(Codec, ComboOptions.Selected(Codec) is { } codec
            ? new SettingsPatch { Codec = codec }
            : null);

    private async void OnScreenChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_rendering.Active && ComboOptions.Selected(Screen) is { } source)
        {
            await ApplyAsync(Screen, async () => Monitor.Apply(await Services.Engine.SetSourceAsync(source)), "Cambiando pantalla…");
        }
    }

    private void OnShowWindowsToggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering.Active && Monitor.Config is { } config)
        {
            _rendering.Run(() => _values.RenderScreens(config));
        }
    }

    private async void OnSystemAudioToggled(object sender, RoutedEventArgs e) =>
        await PatchIfUserAsync(SystemAudio, new SettingsPatch { SystemAudioEnabled = SystemAudio.IsOn });

    private async void OnMicToggled(object sender, RoutedEventArgs e) =>
        await PatchIfUserAsync(Mic, new SettingsPatch { MicEnabled = Mic.IsOn });

    private async void OnMicDeviceChanged(object sender, SelectionChangedEventArgs e) =>
        await PatchIfUserAsync(MicDevice, ComboOptions.Selected(MicDevice) is { } device
            ? new SettingsPatch { MicDeviceId = device }
            : null);

    private async void OnShutdown(object sender, RoutedEventArgs e)
    {
        var confirmed = await App.Window.ConfirmAsync(
            "Detener motor",
            "Se detendrá el motor y dejará de capturar el replay. Podrás volver a iniciarlo con «Reconectar».",
            "Detener");
        if (!confirmed)
        {
            return;
        }

        try
        {
            await Services.ShutdownEngineAsync();
            App.Window.ShowToast("Motor detenido");
        }
        catch (EngineException ex)
        {
            App.Window.ShowToast(ex.Message, InfoBarSeverity.Error);
        }
    }

    // ── Sections (Pages/Settings) ───────────────────────────────

    private void OnHotkeyClicked(object sender, RoutedEventArgs e) => _hotkey.Start();

    private void OnHotkeyLostFocus(object sender, RoutedEventArgs e) => _hotkey.Cancel();

    private async void OnHotkeyKeyDown(object sender, KeyRoutedEventArgs e) => await _hotkey.KeyDownAsync(e);

    private async void OnChangeFolder(object sender, RoutedEventArgs e) =>
        await _folder.ChooseAsync(XamlRoot);

    private async void OnResetFolder(object sender, RoutedEventArgs e) =>
        await PatchAsync(FolderReset, new SettingsPatch { OutputDir = "" });

    private void OnOpenFolder(object sender, RoutedEventArgs e) => _folder.Open(Services.ClipsFolder);

    private void OnAutostartToggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering.Active)
        {
            _desktop.ToggleAutostart();
        }
    }

    private void OnDesktopPrefsToggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering.Active)
        {
            _desktop.SaveToggles((Control)sender);
        }
    }

    private async void OnVolumeChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_rendering.Active)
        {
            await _desktop.SaveVolumeAsync();
        }
    }

    private void OnSoundTest(object sender, RoutedEventArgs e) => _desktop.TestSound(Services.Notifier.TestSound);

    private void OnUploadTextCommitted(object sender, RoutedEventArgs e) => _upload.SaveIfEdited((Control)sender);

    private void OnUploadAutoToggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering.Active)
        {
            _upload.Save(UploadAuto);
        }
    }

    private async void OnUploadTest(object sender, RoutedEventArgs e) => await _upload.TestAsync();

    private async void OnUpdateClicked(object sender, RoutedEventArgs e) => await _updates.ClickAsync();
}
