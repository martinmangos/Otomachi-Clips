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
    private readonly SettingsSections _sections;
    private readonly SupportSection _support;
    private readonly EngineEditor _engine;

    public SettingsPage()
    {
        // XAML initialization raises change events.
        _rendering.Run(InitializeComponent);
        _sections = CreateSections();
        foreach (var panel in _sections.Panels)
        {
            _feedback.AddLabels(panel, ControlsIn);
        }

        _sections.ShowFirst();
        _engine = new EngineEditor(Services, _feedback, _rendering);
        _engine.Watch(QualityChoices, FormatChoices);
        _hotkey = new HotkeyCapture(HotkeyButton, _feedback, () => Monitor.Config?.Hotkey,
            combo => PatchAsync(HotkeyButton, new SettingsPatch { Hotkey = combo }));
        _prefs = new PrefsEditor(Services.Paths.UiPrefsPath, _feedback, RenderPrefs);
        _desktop = CreateDesktopSettings();
        _upload = CreateUploadSettings();
        _values = CreateValuesView();
        _support = new SupportSection(new SupportControls(EngineStateCard, ShutdownButton, InfoEncoder, InfoFiles, ReportButton), Services);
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
        new VideoControls(QualityChoices, FpsCard, BitrateCard, Fps, Bitrate, Resolution, FormatChoices,
            GpuPanel, GpuCard, CaptureGpuChoice),
        new RecordingControls(ReplayToggle, SourceSetting, Duration, SystemAudio, Mic, MicDevice, FolderCard),
        Monitor, Services.Pictures);

    private SettingsSections CreateSections() => new(
        Sections, Scroller,
        (RecordingTab, RecordingSection), (VideoTab, VideoSection), (SoundTab, SoundSection),
        (ShareTab, ShareSection), (GeneralTab, GeneralSection));

    private static AppServices Services => App.Services;

    private static EngineMonitor Monitor => App.Services.Monitor;

    private void OnLoaded(object sender, RoutedEventArgs e)
    {
        Monitor.ConfigChanged += RenderConfig;
        Monitor.Changed += RenderEngineState;
        Services.Updates.Changed += _updates.Render;
        _updates.Render();
        _support.ShowFiles(Services.Paths);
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
            ReplayToggle, SourceButton, Duration, HotkeyButton, Fps, Bitrate, Resolution, CaptureGpuChoice,
            SystemAudio, Mic, MicDevice, StartWithWindows, Overlay, SaveSound, UploadHost, UploadKey, UploadAuto, UploadTest,
        ];
        return [.. single.Where(control => ReferenceEquals(control, content))];
    }

    // ── Rendering ───────────────────────────────────────────────

    private void RenderEngineState()
    {
        var status = Monitor.Status;
        _support.Render(status);
        var online = status is not null;
        Control[] engineControls =
        [
            ReplayToggle, SourceButton, Duration, HotkeyButton, QualityChoices, Fps, Bitrate, Resolution,
            FormatChoices, CaptureGpuChoice, SystemAudio, Mic, FolderChange, FolderReset,
        ];
        foreach (var control in engineControls)
        {
            control.IsEnabled = online;
        }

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

    private Task PatchAsync(Control control, SettingsPatch patch) => _engine.PatchAsync(control, patch);

    private async void OnReplayToggled(object sender, RoutedEventArgs e) => await _engine.ReplayAsync(ReplayToggle);

    private async void OnDurationChanged(object sender, SelectionChangedEventArgs e) =>
        await _engine.NumberAsync(Duration, seconds => new SettingsPatch { ReplayDurationSeconds = seconds });

    private async void OnFpsChanged(object sender, SelectionChangedEventArgs e) =>
        await _engine.NumberAsync(Fps, fps => new SettingsPatch { Fps = fps });

    private async void OnBitrateChanged(NumberBox sender, NumberBoxValueChangedEventArgs args)
    {
        if (!await _engine.BitrateAsync(Bitrate, args.NewValue))
        {
            RenderConfig();
        }
    }

    private async void OnResolutionChanged(object sender, SelectionChangedEventArgs e) =>
        await _engine.TextAsync(Resolution, resolution => new SettingsPatch { OutputResolution = resolution });

    private async void OnCaptureGpuChanged(object sender, SelectionChangedEventArgs e) =>
        await _engine.TextAsync(CaptureGpuChoice, gpu => new SettingsPatch { CaptureGpu = gpu });

    private async void OnChooseSource(object sender, RoutedEventArgs e)
    {
        if (await SourcePickerDialog.ChooseAsync(XamlRoot))
        {
            RenderConfig();
        }
    }

    private void OnSectionChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args) => _sections?.Show();

    private async void OnSystemAudioToggled(object sender, RoutedEventArgs e) =>
        await _engine.PatchIfUserAsync(SystemAudio, new SettingsPatch { SystemAudioEnabled = SystemAudio.IsOn });

    private async void OnMicToggled(object sender, RoutedEventArgs e) =>
        await _engine.PatchIfUserAsync(Mic, new SettingsPatch { MicEnabled = Mic.IsOn });

    private async void OnMicDeviceChanged(object sender, SelectionChangedEventArgs e) =>
        await _engine.TextAsync(MicDevice, device => new SettingsPatch { MicDeviceId = device });

    private async void OnShutdown(object sender, RoutedEventArgs e) => await _support.ShutdownAsync();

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

    private async void OnExportReport(object sender, RoutedEventArgs e) => await _support.ExportReportAsync(XamlRoot);
}
