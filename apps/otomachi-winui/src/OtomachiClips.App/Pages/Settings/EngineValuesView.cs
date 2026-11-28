using CommunityToolkit.WinUI.Controls;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Services;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.Pages.Settings;

internal sealed record VideoControls(
    ComboBox Quality,
    SettingsCard FpsCard,
    SettingsCard BitrateCard,
    ComboBox Fps,
    NumberBox Bitrate,
    ComboBox Resolution,
    ComboBox Codec,
    ComboBox Screen,
    ToggleSwitch ShowWindows);

internal sealed record RecordingControls(
    ToggleSwitch Replay,
    ComboBox Duration,
    ToggleSwitch SystemAudio,
    ToggleSwitch Mic,
    ComboBox MicDevice,
    SettingsCard FolderCard);

/// <summary>Draws the engine's config and catalogs into the settings controls.</summary>
internal sealed class EngineValuesView(VideoControls video, RecordingControls recording, EngineMonitor monitor)
{
    public void Render(EngineConfig config)
    {
        RenderRecording(config);
        RenderQuality(config);
        var codec = config.VideoCodec is { Length: > 0 } c ? c : "h264";
        ComboOptions.Fill(video.Codec, SettingsOptions.Codecs(codec, monitor.Encoders), codec);
        RenderScreens(config);
    }

    /// <summary>Monitors first; windows only on request or when one is already the source.</summary>
    public void RenderScreens(EngineConfig config)
    {
        var current = config.CaptureSourceId;
        if (monitor.Sources.Any(s => s.Id == current && s.Kind != "Monitor"))
        {
            video.ShowWindows.IsOn = true;
        }

        ComboOptions.Fill(video.Screen, SettingsOptions.Screens(monitor.Sources, video.ShowWindows.IsOn), current,
            Format.SourceName(current, monitor.Sources));
    }

    private void RenderRecording(EngineConfig config)
    {
        recording.Replay.IsOn = config.ReplayEnabled;
        ComboOptions.Fill(recording.Duration, SettingsOptions.Durations(config.ReplayDurationSeconds),
            SettingsOptions.Number(config.ReplayDurationSeconds));
        recording.SystemAudio.IsOn = config.SystemAudioEnabled;
        recording.Mic.IsOn = config.MicEnabled;
        var microphones = monitor.Devices.Where(d => d.Kind == "capture").Select(d => (d.Id, d.Name))
            .Prepend(("", "Predeterminado"));
        ComboOptions.Fill(recording.MicDevice, microphones, config.MicDeviceId ?? "", "Dispositivo no disponible");
        recording.FolderCard.Description = config.OutputPath is { Length: > 0 } folder ? folder : "—";
    }

    private void RenderQuality(EngineConfig config)
    {
        var preset = config.QualityPreset is { Length: > 0 } p ? p : "equilibrado";
        ComboOptions.Fill(video.Quality, SettingsOptions.Quality, preset);
        var custom = preset == "personalizado" ? Visibility.Visible : Visibility.Collapsed;
        video.FpsCard.Visibility = custom;
        video.BitrateCard.Visibility = custom;
        ComboOptions.Fill(video.Fps, SettingsOptions.FrameRates(config.TargetFps), SettingsOptions.Number(config.TargetFps));
        video.Bitrate.Value = Math.Round(config.TargetBitrateKbps / 1000.0);
        ComboOptions.Fill(video.Resolution, SettingsOptions.Resolution,
            config.OutputResolution is { Length: > 0 } r ? r : "native");
    }
}
