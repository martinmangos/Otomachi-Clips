using CommunityToolkit.WinUI.Controls;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Services;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.Pages.Settings;

internal sealed record VideoControls(
    ChoiceList Quality,
    SettingsCard FpsCard,
    SettingsCard BitrateCard,
    ComboBox Fps,
    NumberBox Bitrate,
    ComboBox Resolution,
    ChoiceList Format,
    FrameworkElement GpuPanel,
    SettingsCard GpuCard,
    ComboBox Gpu);

internal sealed record RecordingControls(
    ToggleSwitch Replay,
    SettingsCard Source,
    ComboBox Duration,
    ToggleSwitch SystemAudio,
    ToggleSwitch Mic,
    ComboBox MicDevice,
    SettingsCard FolderCard);

/// <summary>Draws the engine's config and catalogs into the settings controls.</summary>
internal sealed class EngineValuesView(VideoControls video, RecordingControls recording, EngineMonitor monitor, SourcePictures pictures)
{
    public void Render(EngineConfig config)
    {
        RenderRecording(config);
        RenderQuality(config);
        var codec = config.VideoCodec is { Length: > 0 } c ? c : "h264";
        video.Format.Show(Choices.Formats(codec, monitor.Encoders), codec);
        RenderGpu(config);
    }

    // Only a PC with two GPUs has something to choose.
    private void RenderGpu(EngineConfig config)
    {
        var gpu = monitor.Status?.CaptureGpu;
        video.GpuPanel.Visibility = gpu is null ? Visibility.Collapsed : Visibility.Visible;
        if (gpu is not null)
        {
            video.GpuCard.Description = GpuText.Description(gpu);
            ComboOptions.Fill(video.Gpu, GpuText.Choices,
                config.CaptureGpu is { Length: > 0 } choice ? choice : "auto");
        }
    }

    private void RenderRecording(EngineConfig config)
    {
        recording.Replay.IsOn = config.ReplayEnabled;
        var source = SourceCatalog.DescribeId(config.CaptureSourceId, monitor.Sources, pictures.AppName);
        recording.Source.Description = $"{source.Title} · {source.Subtitle}";
        ComboOptions.Fill(recording.Duration, SettingsOptions.Durations(config.ReplayDurationSeconds),
            SettingsOptions.Number(config.ReplayDurationSeconds));
        recording.SystemAudio.IsOn = config.SystemAudioEnabled;
        recording.Mic.IsOn = config.MicEnabled;
        var microphones = monitor.Devices.Where(d => d.Kind == "capture").Select(d => (d.Id, d.Name))
            .Prepend(("", "El predeterminado de Windows"));
        ComboOptions.Fill(recording.MicDevice, microphones, config.MicDeviceId ?? "", "No está conectado");
        recording.FolderCard.Description = config.OutputPath is { Length: > 0 } folder ? folder : "—";
    }

    private void RenderQuality(EngineConfig config)
    {
        var preset = config.QualityPreset is { Length: > 0 } p ? p : "equilibrado";
        video.Quality.Show(Choices.Quality(config.ReplayDurationSeconds), preset);
        var custom = preset == Choices.CustomQuality ? Visibility.Visible : Visibility.Collapsed;
        video.FpsCard.Visibility = custom;
        video.BitrateCard.Visibility = custom;
        ComboOptions.Fill(video.Fps, SettingsOptions.FrameRates(config.TargetFps), SettingsOptions.Number(config.TargetFps));
        video.Bitrate.Value = Math.Round(config.TargetBitrateKbps / 1000.0);
        ComboOptions.Fill(video.Resolution, SettingsOptions.Resolution,
            config.OutputResolution is { Length: > 0 } r ? r : "native");
    }
}
