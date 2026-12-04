using System.ComponentModel;
using System.Diagnostics.CodeAnalysis;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Navigation;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Layout;
using OtomachiClips.App.ViewModels;
using OtomachiClips.Core;
using OtomachiClips.Core.Library;
using OtomachiClips.Core.Presentation;
using Windows.Media.Core;
using Windows.Media.Playback;

namespace OtomachiClips.App.Pages;

[SuppressMessage("Design", "CA1001:Types that own disposable fields should be disposable",
    Justification = "A page's player is disposed when navigating away, not through IDisposable.")]
public sealed partial class PlayerPage : Page
{
    private ClipItem? _clip;
    private MediaPlayer? _media;
    private MediaSource? _source;

    public PlayerPage() => InitializeComponent();

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        _clip = e.Parameter is string id ? App.Services.Clips.Find(id) : null;
        if (_clip is null)
        {
            ShowMessage("Este clip ya no está en la biblioteca.");
            return;
        }

        ClipTitle.Text = _clip.Date;
        ClipName.Text = _clip.Name;
        ToolTipService.SetToolTip(ClipName, _clip.Name);
        FactDuration.Text = _clip.Duration;
        FactResolution.Text = _clip.Record.Resolution;
        FactFps.Text = _clip.Record.Fps > 0 ? $"{_clip.Record.Fps} (configurado)" : "—";
        FactCreated.Text = _clip.Date;
        _clip.PropertyChanged += OnClipChanged;
        RenderShare();
        Open(_clip);
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        if (_clip is not null)
        {
            _clip.PropertyChanged -= OnClipChanged;
        }

        Release();
    }

    private void OnSizeChanged(object sender, SizeChangedEventArgs e)
    {
        var gutter = PageMetrics.Gutter(e.NewSize.Width);
        Column.Padding = new Thickness(gutter, 0, gutter, 28);
    }

    private void OnBack(object sender, RoutedEventArgs e) => App.Window.GoBack();

    [SuppressMessage("Performance", "CA1822:Mark members as static",
        Justification = "XAML wires event handlers through the page instance.")]
    private void OnBackAccelerator(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        App.Window.GoBack();
    }

    private void Open(ClipItem clip)
    {
        if (clip.File is not { } file)
        {
            FactSize.Text = "no disponible";
            ShowMessage("No se encontró el archivo de este clip en la carpeta de clips.");
            return;
        }

        try
        {
            FactSize.Text = Format.Bytes(new FileInfo(file).Length);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            FactSize.Text = "no disponible";
        }

        if (!file.EndsWith(".mp4", StringComparison.OrdinalIgnoreCase))
        {
            ShowMessage("Este clip es de prueba y no tiene video.");
            return;
        }

        _source = MediaSource.CreateFromUri(new Uri(file));
        _media = new MediaPlayer { AutoPlay = true };
        _media.MediaOpened += OnMediaOpened;
        _media.MediaFailed += OnMediaFailed;
        _media.Source = _source;
        Player.SetMediaPlayer(_media);
    }

    /// <summary>Stops playback and closes the file so the clip can be deleted.</summary>
    private void Release()
    {
        if (_media is null)
        {
            return;
        }

        _media.MediaOpened -= OnMediaOpened;
        _media.MediaFailed -= OnMediaFailed;
        _media.Pause();
        _media.Source = null;
        Player.SetMediaPlayer(null);
        _media.Dispose();
        _source?.Dispose();
        _media = null;
        _source = null;
    }

    // Media events arrive on a background thread.
    private void OnMediaOpened(MediaPlayer sender, object args)
    {
        var session = sender.PlaybackSession;
        var duration = session.NaturalDuration.TotalSeconds;
        var (width, height) = (session.NaturalVideoWidth, session.NaturalVideoHeight);
        DispatcherQueue.TryEnqueue(() =>
        {
            FactDuration.Text = Format.Clock(duration);
            if (width > 0 && height > 0)
            {
                FactResolution.Text = $"{width}×{height}";
            }
        });
    }

    private void OnMediaFailed(MediaPlayer sender, MediaPlayerFailedEventArgs args)
    {
        Log.Warn($"reproductor: {args.Error} {args.ErrorMessage}");
        DispatcherQueue.TryEnqueue(() =>
        {
            // HEVC and AV1 need a Microsoft Store extension: say so when that is the codec.
            var codec = _clip?.File is { } file ? CodecSniffer.Sniff(file) : null;
            ShowMessage(Format.CodecExtension(codec) is { } extension
                ? $"Este clip es {Format.CodecShortName(codec!)}; instala la extensión «{extension}» de Microsoft Store para reproducirlo. Puedes abrirlo desde «Mostrar en carpeta»."
                : "No se pudo reproducir este clip. El fichero puede estar incompleto o dañado.");
        });
    }

    private void ShowMessage(string text)
    {
        Player.Visibility = Visibility.Collapsed;
        Message.Text = text;
        Message.Visibility = Visibility.Visible;
    }

    private void OnClipChanged(object? sender, PropertyChangedEventArgs e) => RenderShare();

    private void RenderShare()
    {
        ShareButton.Content = _clip?.ShareLabel ?? "Subir";
        ShareButton.IsEnabled = _clip is not null;
        UploadProgress.Visibility = _clip?.BusyVisibility ?? Visibility.Collapsed;
        UploadProgress.Value = _clip?.UploadPercent ?? 0;
    }

    private async void OnShare(object sender, RoutedEventArgs e)
    {
        if (_clip is not null)
        {
            await ClipActions.ShareAsync(_clip);
        }
    }

    private void OnReveal(object sender, RoutedEventArgs e)
    {
        if (_clip is not null)
        {
            ClipActions.Reveal(_clip);
        }
    }

    private async void OnDelete(object sender, RoutedEventArgs e)
    {
        if (_clip is null)
        {
            return;
        }

        var deleted = await ClipActions.DeleteAsync(_clip, async () =>
        {
            Release();
            await Task.Delay(250); // Media Foundation closes the file asynchronously
        });
        if (deleted)
        {
            App.Window.GoBack();
        }
    }
}
