using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using OtomachiClips.App.Layout;
using OtomachiClips.App.Services;
using OtomachiClips.App.ViewModels;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.Controls;

/// <summary>
/// Picks what to record by looking at it (ADR-034): the programs with a window and the screens, each
/// with a live preview. Nothing changes until "Grabar esto".
/// </summary>
public sealed partial class SourcePickerDialog : ContentDialog
{
    private const string ProgramGlyph = "";
    private const string ScreenGlyph = "";
    private const double MaxBodyWidth = 828;
    private const double MaxBodyHeight = 566; // two full rows
    /// <summary>Three cards a row, also in the smallest window.</summary>
    private const double MinCardWidth = 204;
    private const double ShortWindow = 640;

    private readonly List<SourceItem> _programs = [];
    private readonly List<SourceItem> _screens = [];
    private readonly DispatcherTimer _refresh = new() { Interval = TimeSpan.FromSeconds(3) };
    private readonly EngineConfig _config;
    private string _chosen;
    private bool _picturing;
    private bool _fillingCards;
    /// <summary>
    /// True once every card is in its list. The grid takes a list as it is when given one, and the
    /// dialog can mark a tab on its own while the list is still on its way: shown then, the tab
    /// stayed empty.
    /// </summary>
    private bool _loaded;
    private bool _accepted;
    private bool _closed;

    private SourcePickerDialog(EngineConfig config)
    {
        InitializeComponent();
        _config = config;
        _chosen = config.CaptureSourceId;
        PcSound.IsChecked = config.SystemAudioEnabled;
        ComboOptions.Fill(Quality, QualityLabels(config), config.QualityPreset ?? "equilibrado");
        ClipGridLayout.Attach(Cards, minCardWidth: MinCardWidth);
        _refresh.Tick += async (_, _) => await PictureAsync();
        Closed += (_, _) => StopRefreshing();
    }

    private static SourcePictures Pictures => App.Services.Pictures;

    private static IEnumerable<(string Value, string Label)> QualityLabels(EngineConfig config) =>
        Choices.Quality(config.ReplayDurationSeconds)
            .Where(c => c.Value != Choices.CustomQuality || config.QualityPreset == Choices.CustomQuality)
            .Select(c => (c.Value, $"Calidad: {c.Title.ToLowerInvariant()}"));

    /// <summary>
    /// Shows the picker and applies the choice. False when it was closed without choosing or another
    /// dialog is open.
    /// </summary>
    public static async Task<bool> ChooseAsync(XamlRoot root)
    {
        var monitor = App.Services.Monitor;
        if (!monitor.Online || monitor.Config is not { } config)
        {
            App.Window.ShowToast("La grabación no está disponible.", InfoBarSeverity.Error);
            return false;
        }

        var dialog = new SourcePickerDialog(config) { XamlRoot = root };
        dialog.Fit();
        void OnRootChanged(XamlRoot sender, XamlRootChangedEventArgs args) => dialog.Fit();
        root.Changed += OnRootChanged;
        try
        {
            var loading = dialog.LoadAsync();
            var result = await dialog.ShowAsync();
            dialog._accepted |= result == ContentDialogResult.Primary;
            await loading;
        }
        catch (System.Runtime.InteropServices.COMException)
        {
            return false; // another dialog is already open
        }
        finally
        {
            root.Changed -= OnRootChanged;
            dialog.StopRefreshing();
        }

        return dialog._accepted && await dialog.ApplyAsync();
    }

    /// <summary>As large as fits: the dialog's own padding, title and buttons take the rest.</summary>
    private void Fit()
    {
        var size = XamlRoot.Size;
        // The dialog adds about 175 px. A short window also needs to keep clear of the caption
        // buttons at the top.
        var around = size.Height < ShortWindow ? 250 : 206;
        Body.Width = Math.Min(MaxBodyWidth, Math.Max(320, size.Width - 96));
        Body.Height = Math.Min(MaxBodyHeight, Math.Max(240, size.Height - around));
    }

    private async Task LoadAsync()
    {
        IsPrimaryButtonEnabled = false;
        await App.Services.Monitor.ReloadCatalogAsync(); // windows come and go
        if (_closed)
        {
            return;
        }
        var auto = new SourceText(SourceCatalog.AutoTitle, SourceCatalog.AutoSubtitle);
        _programs.Add(new SourceItem(Format.AutoSourceId, auto, ProgramGlyph));
        var primary = SourceCatalog.DescribeId(Format.PrimarySourceId, App.Services.Monitor.Sources, Pictures.AppName);
        _screens.Add(new SourceItem(Format.PrimarySourceId, primary, ScreenGlyph));
        foreach (var source in App.Services.Monitor.Sources)
        {
            var screen = SourceCatalog.IsScreen(source);
            var text = SourceCatalog.Describe(source, Pictures.AppName(source));
            var item = new SourceItem(source.Id, text, screen ? ScreenGlyph : ProgramGlyph)
            {
                AppPath = source.AppPath,
                Minimized = source.Minimized,
            };
            if (source.Minimized)
            {
                item.Placeholder = "Minimizada: ábrela para verla";
            }

            (screen ? _screens : _programs).Add(item);
        }

        _loaded = true;
        Searching.IsActive = false;
        var tab = _screens.Any(s => s.Id == _chosen) ? ScreensTab : AppsTab;
        if (ReferenceEquals(Tabs.SelectedItem, tab))
        {
            _ = ShowTabAsync(); // already marked: marking it again says nothing
        }
        else
        {
            Tabs.SelectedItem = tab;
        }

        _refresh.Start();
        await LoadIconsAsync();
    }

    private async Task LoadIconsAsync()
    {
        foreach (var item in _programs.Where(p => p.AppPath is not null).ToList())
        {
            if (_closed)
            {
                break;
            }

            item.Icon = await Pictures.IconAsync(item.AppPath);
        }
    }

    private List<SourceItem> Visible => ReferenceEquals(Tabs.SelectedItem, ScreensTab) ? _screens : _programs;

    private async void OnTabChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args)
    {
        if (_loaded)
        {
            await ShowTabAsync();
        }
    }

    private async Task ShowTabAsync()
    {
        _fillingCards = true;
        Cards.ItemsSource = Visible;
        Cards.SelectedItem = Visible.FirstOrDefault(i => i.Id == _chosen);
        _fillingCards = false;
        IsPrimaryButtonEnabled = true;
        await PictureAsync();
    }

    /// <summary>
    /// Pictures the cards of the open tab, two at a time. A round still running is not started again.
    /// </summary>
    private async Task PictureAsync()
    {
        if (_picturing || _closed)
        {
            return;
        }

        _picturing = true;
        try
        {
            var pending = Visible.Where(i => !i.Minimized).ToList();
            foreach (var pair in pending.Chunk(2))
            {
                if (_closed)
                {
                    break;
                }

                await Task.WhenAll(pair.Select(PictureAsync));
            }
        }
        finally
        {
            _picturing = false;
        }
    }

    private void StopRefreshing()
    {
        _closed = true;
        _refresh.Stop();
    }

    private static async Task PictureAsync(SourceItem item)
    {
        if (await Pictures.PreviewAsync(item.Id) is { } picture)
        {
            item.Preview = picture;
        }
        else if (item.Preview is null)
        {
            item.Placeholder = "Sin vista previa";
        }
    }

    private void OnSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_fillingCards && Cards.SelectedItem is SourceItem item)
        {
            _chosen = item.Id;
        }
    }

    private void OnCardDoubleTapped(object sender, DoubleTappedRoutedEventArgs e)
    {
        if (Cards.SelectedItem is not null)
        {
            _accepted = true;
            Hide();
        }
    }

    /// <summary>Sends only what changed.</summary>
    private async Task<bool> ApplyAsync()
    {
        var sound = PcSound.IsChecked == true;
        var quality = ComboOptions.Selected(Quality);
        var patch = new SettingsPatch
        {
            SystemAudioEnabled = sound != _config.SystemAudioEnabled ? sound : null,
            QualityPreset = quality != _config.QualityPreset ? quality : null,
        };
        try
        {
            if (patch != new SettingsPatch())
            {
                App.Services.Monitor.Apply(await App.Services.Engine.UpdateSettingsAsync(patch));
            }

            if (_chosen != _config.CaptureSourceId)
            {
                App.Services.Monitor.Apply(await App.Services.Engine.SetSourceAsync(_chosen));
            }

            return true;
        }
        catch (EngineException e)
        {
            App.Window.ShowToast(e.Message, InfoBarSeverity.Error);
            return false;
        }
        finally
        {
            await App.Services.Monitor.ReloadConfigAsync();
        }
    }
}
