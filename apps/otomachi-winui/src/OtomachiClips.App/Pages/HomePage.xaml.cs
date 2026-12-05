using System.Collections.ObjectModel;
using System.Diagnostics.CodeAnalysis;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Layout;
using OtomachiClips.App.Pages.Home;
using OtomachiClips.App.ViewModels;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.Pages;

[SuppressMessage("Design", "CA1001:Types that own disposable fields should be disposable",
    Justification = "Unloaded stops and disposes the preview's active work. Loaded starts a fresh lifetime when the page returns.")]
public sealed partial class HomePage : Page
{
    private const int MaxRecent = 5;

    // One row: as many recent clips as there are columns.
    private int _columns = MaxRecent;
    private readonly ObservableCollection<ClipItem> _recent = [];
    private readonly LivePreview _preview;
    private readonly HotkeyHint _hotkey;
    private string _problems = "\0";
    private bool _saving;

    public HomePage()
    {
        InitializeComponent();
        _preview = new LivePreview(Preview, PreviewGlyph, App.Services);
        _hotkey = new HotkeyHint(HotkeyRow);
        Recent.ItemsSource = _recent;
        ClipGridLayout.Attach(Recent, columns =>
        {
            _columns = Math.Min(columns, MaxRecent);
            // Not during the layout pass that reported the new width.
            DispatcherQueue.TryEnqueue(RenderClips);
        });
        Loaded += (_, _) =>
        {
            App.Services.Monitor.Changed += Render;
            App.Services.Monitor.ConfigChanged += Render;
            App.Services.Clips.Changed += RenderClips;
            _preview.Start();
            Render();
            RenderClips();
        };
        Unloaded += (_, _) =>
        {
            App.Services.Monitor.Changed -= Render;
            App.Services.Monitor.ConfigChanged -= Render;
            App.Services.Clips.Changed -= RenderClips;
            _preview.Stop();
        };
    }

    private void Render()
    {
        var monitor = App.Services.Monitor;
        var status = monitor.Status;
        var recovering = status?.State == "Recovering";
        var on = status is { IsRecording: true } || recovering;

        StatusDot.Set(StateDot, !on ? DotState.Off : recovering ? DotState.Warning : DotState.On);
        SetText(StateTitle, HomeText.Headline(status));

        var source = SourceCatalog.DescribeId(monitor.Config?.CaptureSourceId, monitor.Sources, App.Services.Pictures.AppName);
        SetText(SourceTitle, status is null ? "" : source.Title);
        SetText(SourceDetail, status is null ? "Pulsa «Reconectar» en la esquina inferior izquierda." : source.Subtitle);
        SetText(QualityText, status is null ? "" : HomeText.Quality(status, monitor.Config));
        _hotkey.Show(status);

        BufferPanel.Visibility = on ? Visibility.Visible : Visibility.Collapsed;
        if (status is not null)
        {
            var (percent, text) = HomeText.Memory(status);
            BufferBar.Value = percent;
            SetText(BufferText, text);
        }

        SaveButton.IsEnabled = !_saving && HomeText.CanSave(status);
        PreviewButton.IsEnabled = status is not null;
        _preview.Follow(monitor.Config?.CaptureSourceId);
        RenderProblems(status);
    }

    // Rewriting an unchanged text would make screen readers announce it on every poll.
    private static void SetText(TextBlock block, string text)
    {
        if (block.Text != text)
        {
            block.Text = text;
            block.Visibility = text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        }
    }

    private void RenderProblems(EngineStatus? status)
    {
        var problems = Format.Problems(status);
        var signature = string.Join('\n', problems.Select(p => $"{p.IsError}:{p.Text}"));
        if (signature == _problems)
        {
            return;
        }

        _problems = signature;
        Problems.Children.Clear();
        Problems.Margin = new Thickness(0, 0, 0, problems.Count > 0 ? 8 : 0);
        foreach (var (isError, text) in problems)
        {
            Problems.Children.Add(new InfoBar
            {
                IsOpen = true,
                IsClosable = false,
                Severity = isError ? InfoBarSeverity.Error : InfoBarSeverity.Warning,
                Message = text,
            });
        }
    }

    private void RenderClips()
    {
        var latest = App.Services.Clips.Clips.Take(_columns).ToList();
        if (!latest.SequenceEqual(_recent))
        {
            _recent.Clear();
            latest.ForEach(_recent.Add);
        }

        EmptyText.Visibility = latest.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private void OnPreviewResized(object sender, SizeChangedEventArgs e)
    {
        var height = Math.Round(e.NewSize.Width * 9 / 16);
        if (PreviewButton.Height != height)
        {
            PreviewButton.Height = height;
        }
    }

    private async void OnChooseSource(object sender, RoutedEventArgs e)
    {
        if (await SourcePickerDialog.ChooseAsync(XamlRoot))
        {
            Render();
        }
    }

    private async void OnSave(object sender, RoutedEventArgs e)
    {
        _saving = true;
        SaveButton.IsEnabled = false;
        try
        {
            var saved = await App.Services.SaveReplayAsync("ui");
            App.Window.ShowToast($"Clip guardado: {Path.GetFileName(saved.Path)}");
            await App.Services.Clips.RefreshAsync();
        }
        catch (EngineException ex)
        {
            App.Window.ShowToast(ex.Message, InfoBarSeverity.Error);
        }
        finally
        {
            _saving = false;
            Render();
        }
    }

    private void OnSeeAll(object sender, RoutedEventArgs e) => App.Window.Navigate("library");

    private void OnClipClicked(object sender, ItemClickEventArgs e) => ClipActions.Play((ClipItem)e.ClickedItem);
}
