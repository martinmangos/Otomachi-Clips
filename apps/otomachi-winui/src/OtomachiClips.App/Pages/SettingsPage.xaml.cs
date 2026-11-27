using CommunityToolkit.WinUI.Controls;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.Windows.Storage.Pickers;
using OtomachiClips.App.Services;
using OtomachiClips.App.Shell;
using OtomachiClips.Core;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;
using OtomachiClips.Core.Settings;
using OtomachiClips.Core.Upload;
using Windows.System;
using Windows.UI.Core;

namespace OtomachiClips.App.Pages;

/// <summary>
/// Engine settings are drawn from the engine's config, which is also how a rejected change reverts.
/// Each control shows the result of its change next to it.
/// </summary>
public sealed partial class SettingsPage : Page
{
    private static readonly (string Value, string Label)[] QualityOptions =
        [("rendimiento", "Rendimiento"), ("equilibrado", "Equilibrado"), ("alta", "Alta"), ("personalizado", "Personalizado")];

    private static readonly (string Value, string Label)[] ResolutionOptions =
        [("native", "Nativa"), ("1080p", "1080p"), ("720p", "720p")];

    private readonly Dictionary<Control, TextBlock> _feedback = [];

    // True while code (not the user) is changing controls, so their events do nothing.
    private bool _rendering;
    private bool _capturingHotkey;

    public SettingsPage()
    {
        _rendering = true; // XAML initialization raises change events
        InitializeComponent();
        AddFeedbackLabels();
        _rendering = false;

        Loaded += OnLoaded;
        Unloaded += (_, _) =>
        {
            Monitor.ConfigChanged -= RenderConfig;
            Monitor.Changed -= RenderEngineState;
            Services.Updates.Changed -= RenderUpdates;
        };
    }

    private static AppServices Services => App.Services;

    private static EngineMonitor Monitor => App.Services.Monitor;

    private void OnLoaded(object sender, RoutedEventArgs e)
    {
        Monitor.ConfigChanged += RenderConfig;
        Monitor.Changed += RenderEngineState;
        Services.Updates.Changed += RenderUpdates;
        RenderUpdates();
        InfoPipe.Text = Services.Paths.PipeName;
        InfoDatabase.Text = Services.Paths.DatabasePath;
        InfoConfig.Text = Services.Paths.ConfigPath;
        RenderDesktopPrefs();
        RenderAutostart();
        RenderConfig();
        RenderEngineState();
        if (Monitor.Online)
        {
            _ = Monitor.ReloadCatalogAsync(); // windows and devices change often
        }
    }

    // ── Rendering ───────────────────────────────────────────────

    private void Render(Action draw)
    {
        var previous = _rendering;
        _rendering = true;
        try
        {
            draw();
        }
        finally
        {
            _rendering = previous;
        }
    }

    private void RenderEngineState()
    {
        var status = Monitor.Status;
        EngineStateCard.Description = status is null ? "Sin conexión" : Format.StateLabel(status.State);
        ShutdownButton.IsEnabled = status is not null;
        var online = status is not null;
        foreach (var control in new Control[] { ReplayToggle, Duration, HotkeyButton, Quality, Fps, Bitrate, Resolution, ShowWindows, SystemAudio, Mic, FolderChange, FolderReset })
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

        Render(() =>
        {
            ReplayToggle.IsOn = config.ReplayEnabled;

            // The engine rejects more than one minute (ADR-027).
            var durations = new[] { 15, 30, 60 }.Append(config.ReplayDurationSeconds).Distinct().Order();
            Fill(Duration, durations.Select(s => (s.ToString(), Format.Duration(s))), config.ReplayDurationSeconds.ToString());

            if (!_capturingHotkey)
            {
                HotkeyButton.Content = config.Hotkey is { Length: > 0 } hotkey ? hotkey : "Sin atajo";
            }

            var preset = config.QualityPreset is { Length: > 0 } p ? p : "equilibrado";
            Fill(Quality, QualityOptions, preset);
            var custom = preset == "personalizado" ? Visibility.Visible : Visibility.Collapsed;
            FpsCard.Visibility = custom;
            BitrateCard.Visibility = custom;

            var rates = new[] { 30, 60, 120 }.Append(config.TargetFps).Distinct().Order();
            Fill(Fps, rates.Select(r => (r.ToString(), r.ToString())), config.TargetFps.ToString());
            Bitrate.Value = Math.Round(config.TargetBitrateKbps / 1000.0);
            Fill(Resolution, ResolutionOptions, config.OutputResolution is { Length: > 0 } r ? r : "native");

            RenderCodecs(config);
            RenderScreens(config);

            SystemAudio.IsOn = config.SystemAudioEnabled;
            Mic.IsOn = config.MicEnabled;
            var microphones = Monitor.Devices.Where(d => d.Kind == "capture").Select(d => (d.Id, d.Name)).Prepend(("", "Predeterminado"));
            Fill(MicDevice, microphones, config.MicDeviceId ?? "", "Dispositivo no disponible");

            FolderCard.Description = config.OutputPath is { Length: > 0 } folder ? folder : "—";
        });
        RenderEngineState();
    }

    /// <summary>Only codecs with a hardware encoder; the configured one is always listed.</summary>
    private void RenderCodecs(EngineConfig config)
    {
        var current = config.VideoCodec is { Length: > 0 } codec ? codec : "h264";
        var options = new List<(string, string)>();
        foreach (var candidate in (string[])["h264", "hevc", "av1"])
        {
            var hardware = Monitor.Encoders.FirstOrDefault(e => e.Codec == candidate && e.Hardware);
            if (hardware is null && candidate != current)
            {
                continue;
            }

            var encoder = hardware is not null ? Format.EncoderName(hardware.Name) : (Monitor.Encoders.Length > 0 ? "sin encoder hardware" : "detectando…");
            options.Add((candidate, $"{Format.CodecLongName(candidate)} — {encoder}"));
        }

        Fill(Codec, options, current);
    }

    /// <summary>Monitors first; windows only on request or when one is already the source.</summary>
    private void RenderScreens(EngineConfig config)
    {
        var current = config.CaptureSourceId;
        var currentIsWindow = Monitor.Sources.Any(s => s.Id == current && s.Kind != "Monitor");
        if (currentIsWindow)
        {
            ShowWindows.IsOn = true;
        }

        static string Label(CaptureSource s) => s.Resolution is [var w, var h] ? $"{s.Name} · {w}×{h}" : s.Name;

        var options = Monitor.Sources.Where(s => s.Kind == "Monitor").Select(s => (s.Id, Label(s))).ToList();
        options.Add((Format.AutoSourceId, "Juego automático"));
        if (ShowWindows.IsOn)
        {
            options.AddRange(Monitor.Sources.Where(s => s.Kind != "Monitor").Select(s => (s.Id, $"Ventana: {Label(s)}")));
        }

        Fill(Screen, options, current, Format.SourceName(current, Monitor.Sources));
    }

    private static void Fill(ComboBox box, IEnumerable<(string Value, string Label)> options, string selected, string? missingLabel = null)
    {
        var list = options.ToList();
        if (list.All(o => o.Value != selected) && missingLabel is not null)
        {
            list.Add((selected, missingLabel));
        }

        // Rebuilding closes an open drop-down: only do it when something changed.
        var items = box.Items.Cast<ComboBoxItem>().ToList();
        if (!items.Select(i => ((string)i.Tag, (string)i.Content)).SequenceEqual(list))
        {
            box.Items.Clear();
            foreach (var (value, label) in list)
            {
                box.Items.Add(new ComboBoxItem { Tag = value, Content = label });
            }
        }

        box.SelectedItem = box.Items.Cast<ComboBoxItem>().FirstOrDefault(i => (string)i.Tag == selected);
    }

    private void RenderDesktopPrefs()
    {
        var prefs = UiPrefs.Load(Services.Paths.UiPrefsPath);
        Render(() =>
        {
            Overlay.IsOn = prefs.Overlay;
            SaveSound.IsOn = prefs.Sound;
            Volume.Value = prefs.SoundVolume;
            VolumeCard.IsEnabled = prefs.Sound;
            UploadHost.Text = prefs.UploadHost;
            UploadKey.Password = ""; // the stored key is never shown
            UploadKey.PlaceholderText = prefs.UploadApiKey.Length > 0 ? "•••••••• (guardada)" : "mh_…";
            UploadAuto.IsOn = prefs.UploadAuto;
        });
    }

    private void RenderAutostart()
    {
        try
        {
            var enabled = Services.Autostart.IsEnabled;
            Render(() => StartWithWindows.IsOn = enabled);
        }
        catch (Exception e) when (e is UnauthorizedAccessException or System.Security.SecurityException or IOException)
        {
            Say(StartWithWindows, e.Message, Result.Error);
        }
    }

    // ── Feedback ────────────────────────────────────────────────

    private enum Result
    {
        Working,
        Saved,
        Error,
    }

    private void AddFeedbackLabels()
    {
        // Collected first: wrapping changes each card's content.
        foreach (var card in Content_.Children.OfType<SettingsCard>().Where(c => c.Content is not null).ToList())
        {
            var content = (FrameworkElement)card.Content;
            var label = new TextBlock
            {
                MaxWidth = 240,
                Margin = new Thickness(0, 0, 12, 0),
                VerticalAlignment = VerticalAlignment.Center,
                TextWrapping = TextWrapping.WrapWholeWords,
                Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"],
                Visibility = Visibility.Collapsed, // takes no room while empty
            };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetLiveSetting(label, Microsoft.UI.Xaml.Automation.Peers.AutomationLiveSetting.Polite);
            foreach (var control in ControlsIn(content))
            {
                _feedback[control] = label;
            }

            // The label goes before whatever the card already holds.
            card.Content = null;
            var row = new Grid();
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            Grid.SetColumn(content, 1);
            row.Children.Add(label);
            row.Children.Add(content);
            card.Content = row;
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

    private async void Say(Control control, string text, Result result)
    {
        if (!_feedback.TryGetValue(control, out var label))
        {
            return;
        }

        label.Text = text;
        label.Visibility = text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        label.Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources[result switch
        {
            Result.Saved => "SystemFillColorSuccessBrush",
            Result.Error => "SystemFillColorCriticalBrush",
            _ => "TextFillColorSecondaryBrush",
        }];
        if (result == Result.Saved)
        {
            await Task.Delay(2500);
            if (label.Text == text)
            {
                label.Text = "";
                label.Visibility = Visibility.Collapsed;
            }
        }
    }

    /// <summary>Sends one change and then redraws from the engine's values.</summary>
    private async Task ApplyAsync(Control control, Func<Task> change, string working = "Guardando…")
    {
        Say(control, working, Result.Working);
        try
        {
            await change();
            Say(control, "Guardado", Result.Saved);
        }
        catch (EngineException e)
        {
            Say(control, e.Message, Result.Error);
        }

        await Monitor.ReloadConfigAsync();
    }

    private Task PatchAsync(Control control, SettingsPatch patch) =>
        ApplyAsync(control, async () => Monitor.Apply(await Services.Engine.UpdateSettingsAsync(patch)));

    private static string? Selected(ComboBox box) => (box.SelectedItem as ComboBoxItem)?.Tag as string;

    // ── Engine settings ─────────────────────────────────────────

    private async void OnReplayToggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering)
        {
            await ApplyAsync(ReplayToggle, () => Services.SetReplayAsync(ReplayToggle.IsOn));
        }
    }

    private async void OnDurationChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_rendering && int.TryParse(Selected(Duration), out var seconds))
        {
            await PatchAsync(Duration, new SettingsPatch { ReplayDurationSeconds = seconds });
        }
    }

    private async void OnQualityChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_rendering && Selected(Quality) is { } preset)
        {
            await PatchAsync(Quality, new SettingsPatch { QualityPreset = preset });
        }
    }

    private async void OnFpsChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_rendering && int.TryParse(Selected(Fps), out var fps))
        {
            await PatchAsync(Fps, new SettingsPatch { Fps = fps });
        }
    }

    private async void OnBitrateChanged(NumberBox sender, NumberBoxValueChangedEventArgs args)
    {
        if (_rendering)
        {
            return;
        }

        if (double.IsNaN(args.NewValue) || args.NewValue < 1)
        {
            Say(Bitrate, "Mínimo 1 Mbps.", Result.Error);
            RenderConfig();
            return;
        }

        await PatchAsync(Bitrate, new SettingsPatch { BitrateKbps = (int)Math.Round(args.NewValue * 1000) });
    }

    private async void OnResolutionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_rendering && Selected(Resolution) is { } resolution)
        {
            await PatchAsync(Resolution, new SettingsPatch { OutputResolution = resolution });
        }
    }

    private async void OnCodecChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_rendering && Selected(Codec) is { } codec)
        {
            await PatchAsync(Codec, new SettingsPatch { Codec = codec });
        }
    }

    private async void OnScreenChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_rendering && Selected(Screen) is { } source)
        {
            await ApplyAsync(Screen, async () => Monitor.Apply(await Services.Engine.SetSourceAsync(source)), "Cambiando pantalla…");
        }
    }

    private void OnShowWindowsToggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering && Monitor.Config is { } config)
        {
            Render(() => RenderScreens(config));
        }
    }

    private async void OnSystemAudioToggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering)
        {
            await PatchAsync(SystemAudio, new SettingsPatch { SystemAudioEnabled = SystemAudio.IsOn });
        }
    }

    private async void OnMicToggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering)
        {
            await PatchAsync(Mic, new SettingsPatch { MicEnabled = Mic.IsOn });
        }
    }

    private async void OnMicDeviceChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_rendering && Selected(MicDevice) is { } device)
        {
            await PatchAsync(MicDevice, new SettingsPatch { MicDeviceId = device });
        }
    }

    // ── Hotkey capture ──────────────────────────────────────────

    private void OnHotkeyClicked(object sender, RoutedEventArgs e)
    {
        _capturingHotkey = true;
        HotkeyButton.Content = "Pulsa la combinación…";
        Say(HotkeyButton, "", Result.Working);
    }

    private void OnHotkeyLostFocus(object sender, RoutedEventArgs e) => EndHotkeyCapture();

    private void EndHotkeyCapture()
    {
        if (!_capturingHotkey)
        {
            return;
        }

        _capturingHotkey = false;
        HotkeyButton.Content = Monitor.Config?.Hotkey is { Length: > 0 } hotkey ? hotkey : "Sin atajo";
    }

    private async void OnHotkeyKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (!_capturingHotkey)
        {
            return;
        }

        if (e.Key == VirtualKey.Tab)
        {
            EndHotkeyCapture();
            return;
        }

        e.Handled = true;
        if (e.Key == VirtualKey.Escape)
        {
            EndHotkeyCapture();
            return;
        }

        var code = (int)e.Key;
        if (HotkeyCombo.IsModifier(code))
        {
            return;
        }

        if (HotkeyCombo.KeyName(code) is not { } key)
        {
            Say(HotkeyButton, "Tecla no válida: usa A-Z, 0-9 o F1-F24.", Result.Error);
            return;
        }

        var control = IsDown(VirtualKey.Control);
        var alt = IsDown(VirtualKey.Menu);
        var shift = IsDown(VirtualKey.Shift);
        var windows = IsDown(VirtualKey.LeftWindows) || IsDown(VirtualKey.RightWindows);
        if (!(control || alt || shift || windows))
        {
            Say(HotkeyButton, "Añade Ctrl, Alt, Mayús o Win.", Result.Error);
            return;
        }

        var combo = HotkeyCombo.Combine(control, alt, shift, windows, key);
        _capturingHotkey = false;
        HotkeyButton.Content = combo;
        await PatchAsync(HotkeyButton, new SettingsPatch { Hotkey = combo });
    }

    private static bool IsDown(VirtualKey key) =>
        InputKeyboardSource.GetKeyStateForCurrentThread(key).HasFlag(CoreVirtualKeyStates.Down);

    // ── Folder ──────────────────────────────────────────────────

    private async void OnChangeFolder(object sender, RoutedEventArgs e)
    {
        Say(FolderChange, "", Result.Working);
        try
        {
            var picker = new FolderPicker(XamlRoot.ContentIslandEnvironment.AppWindowId);
            if (await picker.PickSingleFolderAsync() is { } folder)
            {
                await PatchAsync(FolderChange, new SettingsPatch { OutputDir = folder.Path });
            }
        }
        catch (System.Runtime.InteropServices.COMException ex)
        {
            Log.Warn($"selector de carpeta: {ex.Message}");
            Say(FolderChange, ex.Message, Result.Error);
        }
    }

    private async void OnResetFolder(object sender, RoutedEventArgs e) =>
        await PatchAsync(FolderReset, new SettingsPatch { OutputDir = "" });

    private void OnOpenFolder(object sender, RoutedEventArgs e)
    {
        try
        {
            Explorer.OpenFolder(Services.ClipsFolder);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or System.ComponentModel.Win32Exception)
        {
            Say(FolderChange, ex.Message, Result.Error);
        }
    }

    // ── Desktop preferences ─────────────────────────────────────

    private void OnAutostartToggled(object sender, RoutedEventArgs e)
    {
        if (_rendering)
        {
            return;
        }

        try
        {
            Services.Autostart.SetEnabled(StartWithWindows.IsOn);
            Say(StartWithWindows, "Guardado", Result.Saved);
        }
        catch (Exception ex) when (ex is UnauthorizedAccessException or System.Security.SecurityException or IOException)
        {
            Say(StartWithWindows, ex.Message, Result.Error);
        }

        RenderAutostart();
    }

    private bool SavePrefs(Control control, Action<UiPrefs> change)
    {
        try
        {
            var prefs = UiPrefs.Load(Services.Paths.UiPrefsPath);
            change(prefs);
            prefs.Save(Services.Paths.UiPrefsPath);
            Say(control, "Guardado", Result.Saved);
            return true;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            Say(control, e.Message, Result.Error);
            RenderDesktopPrefs();
            return false;
        }
    }

    private void OnDesktopPrefsToggled(object sender, RoutedEventArgs e)
    {
        if (_rendering)
        {
            return;
        }

        VolumeCard.IsEnabled = SaveSound.IsOn;
        SavePrefs((Control)sender, prefs =>
        {
            prefs.Overlay = Overlay.IsOn;
            prefs.Sound = SaveSound.IsOn;
        });
    }

    private async void OnVolumeChanged(object sender, Microsoft.UI.Xaml.Controls.Primitives.RangeBaseValueChangedEventArgs e)
    {
        if (_rendering)
        {
            return;
        }

        // Dragging raises many changes: save once the value settles.
        var value = Volume.Value;
        await Task.Delay(350);
        if (Volume.Value == value)
        {
            SavePrefs(Volume, prefs => prefs.SoundVolume = (int)value);
        }
    }

    private void OnSoundTest(object sender, RoutedEventArgs e)
    {
        if (!Services.Notifier.TestSound((int)Volume.Value))
        {
            Say(SoundTest, "No hay voces en la carpeta sounds.", Result.Error);
        }
    }

    // ── Updates ─────────────────────────────────────────────────

    private void RenderUpdates()
    {
        var updates = Services.Updates;
        var detail = updates.State switch
        {
            UpdateState.Checking => "Buscando actualizaciones…",
            UpdateState.UpToDate => "Es la última versión.",
            UpdateState.Ready => $"La {updates.ReadyVersion} está lista. Al instalarla se detiene el motor un momento.",
            UpdateState.Failed => "No se pudo buscar actualizaciones.",
            UpdateState.NotInstalled => "Sin instalar: las actualizaciones solo funcionan con el instalador.",
            _ => "",
        };
        UpdateCard.Description = detail.Length > 0 ? $"{updates.CurrentVersion}. {detail}" : updates.CurrentVersion;
        UpdateButton.Content = updates.State == UpdateState.Ready ? "Reiniciar y actualizar" : "Buscar actualizaciones";
        UpdateButton.IsEnabled = updates.State is not (UpdateState.Checking or UpdateState.NotInstalled);
    }

    private async void OnUpdateClicked(object sender, RoutedEventArgs e)
    {
        if (Services.Updates.State == UpdateState.Ready)
        {
            UpdateButton.IsEnabled = false;
            await ((App)Application.Current).UpdateAndRestartAsync();
        }
        else
        {
            await Services.Updates.CheckAsync();
        }
    }

    // ── Upload ──────────────────────────────────────────────────

    private bool SaveUploadPrefs(Control control)
    {
        var host = UploadHost.Text.Trim().TrimEnd('/');
        var key = UploadKey.Password.Trim();
        var saved = SavePrefs(control, prefs =>
        {
            prefs.UploadHost = host;
            if (key.Length > 0)
            {
                prefs.UploadApiKey = key; // empty keeps the stored one
            }

            prefs.UploadAuto = UploadAuto.IsOn;
        });
        if (saved)
        {
            RenderDesktopPrefs();
        }

        return saved;
    }

    private void OnUploadTextCommitted(object sender, RoutedEventArgs e)
    {
        var prefs = UiPrefs.Load(Services.Paths.UiPrefsPath);
        if (UploadHost.Text.Trim().TrimEnd('/') != prefs.UploadHost || UploadKey.Password.Trim().Length > 0)
        {
            SaveUploadPrefs((Control)sender);
        }
    }

    private void OnUploadAutoToggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering)
        {
            SaveUploadPrefs(UploadAuto);
        }
    }

    private async void OnUploadTest(object sender, RoutedEventArgs e)
    {
        if (!SaveUploadPrefs(UploadTest))
        {
            return;
        }

        var prefs = UiPrefs.Load(Services.Paths.UiPrefsPath);
        Say(UploadTest, "Probando…", Result.Working);
        UploadTest.IsEnabled = false;
        try
        {
            var answer = await Services.Uploads.Client.TestConnectionAsync(prefs.UploadHost, prefs.UploadApiKey);
            Say(UploadTest, answer, Result.Working);
        }
        catch (UploadException ex)
        {
            Say(UploadTest, ex.Message, Result.Error);
        }
        finally
        {
            UploadTest.IsEnabled = true;
        }
    }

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
}
