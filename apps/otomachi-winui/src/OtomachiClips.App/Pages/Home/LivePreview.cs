using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Services;

namespace OtomachiClips.App.Pages.Home;

/// <summary>
/// The picture of what is being recorded, refreshed while the page and the window are on screen.
/// </summary>
internal sealed class LivePreview : IDisposable
{
    private readonly Image _image;
    private readonly FontIcon _placeholder;
    private readonly AppServices _services;
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromSeconds(2) };
    private string? _source;
    private bool _picturing;
    private CancellationTokenSource? _visible;

    public LivePreview(Image image, FontIcon placeholder, AppServices services)
    {
        _image = image;
        _placeholder = placeholder;
        _services = services;
        _timer.Tick += async (_, _) => await RefreshAsync();
    }

    public void Start()
    {
        _services.Monitor.VisibilityChanged += UpdateVisibility;
        UpdateVisibility();
    }

    public void Stop()
    {
        _services.Monitor.VisibilityChanged -= UpdateVisibility;
        Hide();
    }

    public void Dispose() => Stop();

    private void UpdateVisibility()
    {
        if (!_services.Monitor.WindowVisible)
        {
            Hide();
        }
        else if (_visible is null)
        {
            _visible = new CancellationTokenSource();
            _timer.Start();
            _ = RefreshAsync();
        }
    }

    private void Hide()
    {
        _timer.Stop();
        _visible?.Cancel();
        _visible?.Dispose();
        _visible = null;
        Show(null);
    }

    /// <summary>The source to picture; a change drops the old picture at once.</summary>
    public void Follow(string? source)
    {
        if (source == _source)
        {
            return;
        }

        _source = source;
        Show(null);
        _ = RefreshAsync();
    }

    private async Task RefreshAsync()
    {
        if (_picturing || _visible is not { } session || _source is not { Length: > 0 } source || !_services.Monitor.Online)
        {
            return;
        }

        _picturing = true;
        try
        {
            var picture = await _services.Pictures.PreviewAsync(source, session.Token);
            // A failed round keeps the last picture; a stale one is dropped.
            if (ReferenceEquals(session, _visible) && source == _source && picture is not null)
            {
                Show(picture);
            }
        }
        finally
        {
            _picturing = false;
        }
    }

    private void Show(Microsoft.UI.Xaml.Media.ImageSource? picture)
    {
        _image.Source = picture;
        _placeholder.Visibility = picture is null ? Visibility.Visible : Visibility.Collapsed;
    }
}
