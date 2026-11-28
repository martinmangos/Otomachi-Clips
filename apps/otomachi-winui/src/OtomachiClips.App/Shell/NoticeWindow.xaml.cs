using Microsoft.UI;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using OtomachiClips.Core;
using OtomachiClips.Core.Notifications;
using Windows.Graphics;
using Windows.UI;
using Windows.UI.ViewManagement;

namespace OtomachiClips.App.Shell;

/// <summary>
/// "Clip guardado": a small always-on-top window that never takes focus, lets clicks through and is
/// excluded from capture, so it never ends up inside the next clip. Nothing is injected into games:
/// it shows over windowed and borderless games; exclusive fullscreen may cover it.
/// </summary>
public sealed partial class NoticeWindow : Window
{
    private const int Width = 340;
    private const int Height = 68;
    private const int Margin = 24;
    private static readonly TimeSpan Hold = TimeSpan.FromSeconds(3);

    private readonly nint _handle;
    private readonly Microsoft.UI.Dispatching.DispatcherQueueTimer _hideTimer;
    private Storyboard? _holdStoryboard;
    private bool _visible;

    public unsafe NoticeWindow()
    {
        InitializeComponent();
        _handle = WinRT.Interop.WindowNative.GetWindowHandle(this);

        var presenter = OverlappedPresenter.CreateForContextMenu();
        presenter.IsAlwaysOnTop = true;
        AppWindow.SetPresenter(presenter);
        AppWindow.IsShownInSwitchers = false;

        var style = NativeMethods.GetWindowLongPtr(_handle, NativeMethods.GwlExStyle);
        NativeMethods.SetWindowLongPtr(
            _handle,
            NativeMethods.GwlExStyle,
            style | NativeMethods.WsExNoActivate | NativeMethods.WsExToolWindow | NativeMethods.WsExLayered | NativeMethods.WsExTransparent);
        NativeMethods.SetLayeredWindowAttributes(_handle, 0, 255, NativeMethods.LwaAlpha);

        var corners = NativeMethods.DwmwcpRound;
        NativeMethods.DwmSetWindowAttribute(_handle, NativeMethods.DwmaWindowCornerPreference, &corners, sizeof(int));

        // The override only exists to screenshot the notice while testing.
        if (Environment.GetEnvironmentVariable("OTOMACHI_NOTICE_CAPTURABLE") != "1"
            && !NativeMethods.SetWindowDisplayAffinity(_handle, NativeMethods.WdaExcludeFromCapture))
        {
            Log.Warn("el aviso no se pudo excluir de la captura");
        }

        _hideTimer = DispatcherQueue.CreateTimer();
        _hideTimer.Interval = Hold;
        _hideTimer.IsRepeating = false;
        _hideTimer.Tick += (_, _) => HideNotice();
    }

    public void Present(Notice notice)
    {
        TitleText.Text = notice.Title;
        DetailText.Text = notice.Detail;
        var color = notice.Kind == NoticeKind.Error ? Color.FromArgb(255, 255, 84, 112) : Color.FromArgb(255, 53, 212, 154);
        HoldBar.Fill = new SolidColorBrush(color);
        TitleText.Foreground = new SolidColorBrush(notice.Kind == NoticeKind.Error ? Color.FromArgb(255, 255, 128, 149) : Colors.White);

        var busy = notice.Kind == NoticeKind.Busy;
        BusyBar.IsIndeterminate = notice.Percent is null;
        BusyBar.Value = notice.Percent ?? 0;
        BusyBar.Visibility = busy ? Visibility.Visible : Visibility.Collapsed;
        HoldBar.Visibility = busy ? Visibility.Collapsed : Visibility.Visible;

        _hideTimer.Stop();
        _holdStoryboard?.Stop();
        Place();
        if (!_visible)
        {
            _visible = true;
            AppWindow.Show(activateWindow: false);
            AnimateIn();
        }

        if (!busy)
        {
            _holdStoryboard = Animate(HoldScale, "ScaleX", 1, 0, Hold);
            _hideTimer.Start();
        }
    }

    private void HideNotice()
    {
        _visible = false;
        NativeMethods.ShowWindow(_handle, NativeMethods.SwHide);
    }

    /// <summary>Top right corner of the primary monitor, at its scale.</summary>
    private void Place()
    {
        var area = DisplayArea.Primary.OuterBounds;
        var scale = NativeMethods.GetDpiForWindow(_handle) / 96.0;
        var width = (int)(Width * scale);
        var margin = (int)(Margin * scale);
        AppWindow.MoveAndResize(new RectInt32(area.X + area.Width - width - margin, area.Y + margin, width, (int)(Height * scale)));
    }

    private void AnimateIn()
    {
        if (!new UISettings().AnimationsEnabled)
        {
            return;
        }

        Animate(CardOffset, "X", 24, 0, TimeSpan.FromMilliseconds(220), new CubicEase { EasingMode = EasingMode.EaseOut });
        Animate(Card, "Opacity", 0, 1, TimeSpan.FromMilliseconds(220));
    }

    private static Storyboard Animate(
        DependencyObject target, string property, double from, double to, TimeSpan duration, EasingFunctionBase? easing = null)
    {
        var animation = new DoubleAnimation { From = from, To = to, Duration = duration, EasingFunction = easing };
        Storyboard.SetTarget(animation, target);
        Storyboard.SetTargetProperty(animation, property);
        var storyboard = new Storyboard();
        storyboard.Children.Add(animation);
        storyboard.Begin();
        return storyboard;
    }
}
