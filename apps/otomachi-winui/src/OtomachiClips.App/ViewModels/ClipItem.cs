using CommunityToolkit.Mvvm.ComponentModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using OtomachiClips.Core.Library;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.ViewModels;

/// <summary>One clip as shown in the grid.</summary>
public sealed partial class ClipItem : ObservableObject
{
    public ClipItem(ClipRecord record, string? file, string? uploadUrl)
    {
        Record = record;
        File = file;
        UploadUrl = uploadUrl;
        Name = Path.GetFileName(record.FilePath);
        Details = $"{record.Resolution} · {record.Fps} fps";
        Date = Format.Date(record.CreatedAt);
        Duration = Format.Clock((record.EndTimestamp - record.StartTimestamp) / 1e9);
        Thumbnail = LoadThumbnail(file);
    }

    public ClipRecord Record { get; }

    /// <summary>Resolved path; null when the file is missing or outside the clip folders.</summary>
    public string? File { get; }

    public string Name { get; }

    public string Details { get; }

    public string Date { get; }

    public string Duration { get; }

    /// <summary>The <c>.jpg</c> next to the clip; old clips have none.</summary>
    public ImageSource? Thumbnail { get; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(IsUploaded))]
    [NotifyPropertyChangedFor(nameof(UploadedVisibility))]
    [NotifyPropertyChangedFor(nameof(ShareLabel))]
    public partial string? UploadUrl { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(BusyVisibility))]
    [NotifyPropertyChangedFor(nameof(ShareLabel))]
    [NotifyPropertyChangedFor(nameof(CanShare))]
    public partial bool IsUploading { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(ShareLabel))]
    public partial double UploadPercent { get; set; }

    public bool IsUploaded => UploadUrl is not null;

    public Visibility UploadedVisibility => IsUploaded ? Visibility.Visible : Visibility.Collapsed;

    public Visibility BusyVisibility => IsUploading ? Visibility.Visible : Visibility.Collapsed;

    public bool CanShare => !IsUploading;

    public string ShareLabel => IsUploading ? $"Subiendo… {(int)UploadPercent} %" : IsUploaded ? "Copiar enlace" : "Subir";

    /// <summary>What screen readers announce for the grid item.</summary>
    public override string ToString() => $"Clip del {Date}, {Duration}, {Details}";

    private static BitmapImage? LoadThumbnail(string? file)
    {
        if (file is null)
        {
            return null;
        }

        var jpg = Path.ChangeExtension(file, ".jpg");
        return System.IO.File.Exists(jpg)
            ? new BitmapImage { DecodePixelWidth = 480, UriSource = new Uri(jpg) }
            : null;
    }
}
