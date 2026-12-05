using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Pages;
using OtomachiClips.App.Shell;
using Windows.Graphics;

namespace OtomachiClips.App;

public sealed partial class MainWindow : Window
{
    private readonly Microsoft.UI.Dispatching.DispatcherQueueTimer _toastTimer;
    private readonly nint _handle;
    private readonly OverlappedPresenter _presenter = OverlappedPresenter.Create();
    private bool _placed;

    public MainWindow()
    {
        InitializeComponent();
        _handle = WinRT.Interop.WindowNative.GetWindowHandle(this);
        AppWindow.SetPresenter(_presenter);

        ExtendsContentIntoTitleBar = true;
        SetTitleBar(DragArea);
        AppWindow.TitleBar.PreferredHeightOption = TitleBarHeightOption.Standard;
        Root.Loaded += (_, _) =>
        {
            MatchTitleBarHeight();
            Root.XamlRoot.Changed += (_, _) => MatchTitleBarHeight(); // moved to a monitor with another scale
        };
        AppWindow.TitleBar.PreferredTheme = TitleBarTheme.UseDefaultAppMode;
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "AppIcon.ico"));
        AppWindow.Closing += OnClosing;
        AppWindow.Changed += (_, _) => UpdateWindowVisibility();

        _toastTimer = DispatcherQueue.CreateTimer();
        _toastTimer.Interval = TimeSpan.FromSeconds(4.5);
        _toastTimer.IsRepeating = false;
        _toastTimer.Tick += (_, _) => Toast.IsOpen = false;

        App.Services.Monitor.Changed += RenderEngine;
        App.Services.Clips.Changed += RenderClipCount;
        RenderEngine();

        Navigate("home");
    }

    public XamlRoot DialogRoot => Root.XamlRoot;

    /// <summary>Shows the window (also from the tray or a second launch) and brings it to the front.</summary>
    public void ShowAndActivate()
    {
        if (!_placed)
        {
            _placed = true;
            PlaceInitially();
        }

        AppWindow.Show();
        if (_presenter.State == OverlappedPresenterState.Minimized)
        {
            _presenter.Restore();
        }

        Activate();
        UpdateWindowVisibility();
        NativeMethods.SetForegroundWindow(_handle);
    }

    private void UpdateWindowVisibility()
    {
        var services = App.Services;
        var visible = AppWindow.IsVisible && _presenter.State != OverlappedPresenterState.Minimized;
        if (services.Monitor.WindowVisible == visible)
        {
            return;
        }
        services.Monitor.WindowVisible = visible;
        if (visible)
        {
            services.Monitor.Refresh();
            _ = services.Clips.RefreshAsync();
        }
    }

    public void Navigate(string tag, object? parameter = null)
    {
        var page = tag switch
        {
            "library" => typeof(LibraryPage),
            "settings" => typeof(SettingsPage),
            "player" => typeof(PlayerPage),
            _ => typeof(HomePage),
        };
        if (ContentFrame.CurrentSourcePageType != page || parameter is not null)
        {
            ContentFrame.Navigate(page, parameter);
            if (page != typeof(PlayerPage))
            {
                ContentFrame.BackStack.Clear(); // only the player goes "back"
            }
        }
    }

    public void GoBack()
    {
        if (ContentFrame.CanGoBack)
        {
            ContentFrame.GoBack();
        }
    }

    /// <summary>A short message at the bottom of the window.</summary>
    public void ShowToast(string message, InfoBarSeverity severity = InfoBarSeverity.Success)
    {
        Toast.Severity = severity;
        Toast.Message = message;
        Toast.IsOpen = true;
        _toastTimer.Stop();
        if (severity != InfoBarSeverity.Error)
        {
            _toastTimer.Start(); // errors stay until closed
        }
    }

    public async Task<bool> ConfirmAsync(string title, string message, string confirm)
    {
        var dialog = new ContentDialog
        {
            XamlRoot = DialogRoot,
            Title = title,
            Content = new TextBlock { Text = message, TextWrapping = TextWrapping.WrapWholeWords },
            PrimaryButtonText = confirm,
            CloseButtonText = "Cancelar",
            DefaultButton = ContentDialogButton.Close,
        };
        try
        {
            return await dialog.ShowAsync() == ContentDialogResult.Primary;
        }
        catch (System.Runtime.InteropServices.COMException)
        {
            return false; // another dialog is already open
        }
    }

    private void PlaceInitially()
    {
        var scale = NativeMethods.GetDpiForWindow(_handle) / 96.0;
        var area = DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Primary).WorkArea;
        var width = Math.Min((int)(1200 * scale), area.Width);
        var height = Math.Min((int)(780 * scale), area.Height);
        AppWindow.MoveAndResize(new RectInt32(area.X + (area.Width - width) / 2, area.Y + (area.Height - height) / 2, width, height));
        _presenter.PreferredMinimumWidth = Math.Min((int)(760 * scale), area.Width);
        _presenter.PreferredMinimumHeight = Math.Min((int)(560 * scale), area.Height);
    }

    // Closing only hides: the app lives in the tray so notices and auto upload keep working.
    private void OnClosing(AppWindow sender, AppWindowClosingEventArgs args)
    {
        args.Cancel = true;
        if (ContentFrame.CurrentSourcePageType == typeof(PlayerPage))
        {
            GoBack(); // stops the video
        }

        App.Services.Monitor.WindowVisible = false;
        AppWindow.Hide();
    }

    private void RenderEngine()
    {
        var online = App.Services.Monitor.Online;
        StatusDot.Set(EngineDot, online ? DotState.On : DotState.Off);

        EngineText.Text = online ? "Todo listo" : "Sin conexión";
        ReconnectButton.Visibility = online || Compact ? Visibility.Collapsed : Visibility.Visible;
        ToolTipService.SetToolTip(EngineCard, EngineText.Text);
    }

    private bool Compact => Navigation.DisplayMode != NavigationViewDisplayMode.Expanded;

    // The narrow pane keeps only what is centered on its icon column: the mark and the status dot.
    private void OnDisplayModeChanged(NavigationView sender, NavigationViewDisplayModeChangedEventArgs args)
    {
        var visibility = Compact ? Visibility.Collapsed : Visibility.Visible;
        BrandText.Visibility = visibility;
        EngineText.Visibility = visibility;
        // In the narrow pane the footer does not stretch: match the 40 px of the navigation items.
        EngineCard.Width = Compact ? 40 : double.NaN;
        EngineCard.HorizontalAlignment = Compact ? HorizontalAlignment.Left : HorizontalAlignment.Stretch;
        RenderEngine();
    }

    private void MatchTitleBarHeight()
    {
        var scale = Root.XamlRoot.RasterizationScale;
        if (AppWindow.TitleBar.Height > 0)
        {
            TitleRow.Height = new GridLength(AppWindow.TitleBar.Height / scale);
        }
    }

    private void RenderClipCount()
    {
        var count = App.Services.Clips.Clips.Count;
        ClipCount.Value = count;
        ClipCount.Visibility = count > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private async void OnReconnect(object sender, RoutedEventArgs e)
    {
        await Core.Platform.EngineLauncher.EnsureRunningAsync(App.Services.Engine, AppContext.BaseDirectory);
        await App.Services.Monitor.PollAsync();
    }

    private void OnNavigationInvoked(NavigationView sender, NavigationViewItemInvokedEventArgs args)
    {
        if (args.InvokedItemContainer?.Tag is string tag)
        {
            Navigate(tag);
        }
    }

    private void OnNavigated(object sender, NavigationEventArgs e)
    {
        Navigation.SelectedItem = e.SourcePageType == typeof(HomePage) ? HomeItem
            : e.SourcePageType == typeof(SettingsPage) ? SettingsItem
            : LibraryItem;
    }
}
