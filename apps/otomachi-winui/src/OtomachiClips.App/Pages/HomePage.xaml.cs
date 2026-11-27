using System.Collections.ObjectModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Layout;
using OtomachiClips.App.ViewModels;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.Pages;

public sealed partial class HomePage : Page
{
    private const int MaxRecent = 5;

    // One row: as many recent clips as there are columns.
    private int _columns = MaxRecent;
    private readonly ObservableCollection<ClipItem> _recent = [];
    private string _problems = "\0";
    private bool _saving;

    public HomePage()
    {
        InitializeComponent();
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
            App.Services.Clips.Changed += RenderClips;
            Render();
            RenderClips();
        };
        Unloaded += (_, _) =>
        {
            App.Services.Monitor.Changed -= Render;
            App.Services.Clips.Changed -= RenderClips;
        };
    }

    private void Render()
    {
        var monitor = App.Services.Monitor;
        var status = monitor.Status;
        var recovering = status?.State == "Recovering";
        var on = status is { IsRecording: true } || recovering;

        StatusDot.Set(StateDot, !on ? DotState.Off : recovering ? DotState.Warning : DotState.On);

        SetText(StateTitle, on ? "Instant Replay activado" : "Instant Replay desactivado");
        SetText(RecordingText, status is null ? "Motor sin conexión."
            : recovering ? "Recuperando la captura…"
            : on ? $"Grabando: {Format.RecordingSummary(status, monitor.ActiveSource, monitor.Config, monitor.Sources)}"
            : "La captura está detenida. Actívala en Ajustes.");
        SetText(HotkeyText, status is { Hotkey.Length: > 0, HotkeyRegistered: true }
            ? $"Pulsa {status.Hotkey} para guardar los últimos {Format.Duration(status.ReplayDurationSeconds)}."
            : "");
        HotkeyText.Visibility = HotkeyText.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;

        BufferPanel.Visibility = on ? Visibility.Visible : Visibility.Collapsed;
        if (status is not null)
        {
            // Steps of 5: every change of a ProgressBar animates, which costs far more than polling.
            var raw = Math.Clamp(status.BufferUsagePercent, 0, 100);
            var percent = raw >= 99 ? 100 : Math.Floor(raw / 5) * 5;
            BufferBar.Value = percent;
            SetText(BufferText, $"Búfer al {percent:0} %");
        }

        SaveButton.IsEnabled = !_saving && status is { IsRecording: true };
        RenderProblems(status);
    }

    // Rewriting an unchanged text would make screen readers announce it on every poll.
    private static void SetText(TextBlock block, string text)
    {
        if (block.Text != text)
        {
            block.Text = text;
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
