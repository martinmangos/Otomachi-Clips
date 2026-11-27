using System.Collections.ObjectModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Navigation;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Layout;
using OtomachiClips.App.Shell;
using OtomachiClips.App.ViewModels;
using Windows.System;

namespace OtomachiClips.App.Pages;

public sealed partial class LibraryPage : Page
{
    private readonly ObservableCollection<ClipItem> _visible = [];

    private bool _showNewest;

    public LibraryPage()
    {
        InitializeComponent();
        Grid_.ItemsSource = _visible;
        ClipGridLayout.Attach(Grid_);
        Loaded += (_, _) =>
        {
            App.Services.Clips.Changed += Render;
            Render();
            if (_showNewest && _visible.Count > 0)
            {
                // After layout: the grid keeps the old items in view when newer ones were added above.
                var first = _visible[0];
                DispatcherQueue.TryEnqueue(() => Grid_.ScrollIntoView(first, ScrollIntoViewAlignment.Leading));
            }
        };
        Unloaded += (_, _) => App.Services.Clips.Changed -= Render;
    }

    // The cards follow the page column; the last one's gap hangs into the right gutter.
    private void OnSizeChanged(object sender, SizeChangedEventArgs e)
    {
        var gutter = PageMetrics.Gutter(e.NewSize.Width);
        Grid_.Padding = new Thickness(gutter, 0, gutter - ClipGridLayout.Gap, 28);
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        // Coming back from the player keeps the position; any other visit starts at the newest clip.
        _showNewest = e.NavigationMode != NavigationMode.Back;

        _ = App.Services.Clips.RefreshAsync();
    }

    private void Render()
    {
        var store = App.Services.Clips;
        var query = Search.Text.Trim();
        IEnumerable<ClipItem> clips = store.Clips;
        if (query.Length > 0)
        {
            clips = clips.Where(c => c.Name.Contains(query, StringComparison.CurrentCultureIgnoreCase)
                || c.Date.Contains(query, StringComparison.CurrentCultureIgnoreCase));
        }

        clips = Sort.SelectedIndex switch
        {
            1 => clips.OrderBy(c => c.Record.CreatedAt),
            2 => clips.OrderByDescending(c => c.Record.EndTimestamp - c.Record.StartTimestamp),
            _ => clips,
        };

        var target = clips.ToList();
        if (!target.SequenceEqual(_visible))
        {
            _visible.Clear();
            target.ForEach(_visible.Add);
        }

        var total = store.Clips.Count;
        Summary.Text = query.Length > 0 ? $"{target.Count} de {total} clips" : total == 1 ? "1 clip" : $"{total} clips";
        LibraryError.Message = store.Error ?? "";
        LibraryError.IsOpen = store.Error is not null;
        LibraryError.Visibility = store.Error is not null ? Visibility.Visible : Visibility.Collapsed;
        EmptyText.Text = target.Count > 0 ? ""
            : query.Length > 0 ? "Ningún clip coincide con la búsqueda."
            : "Aún no hay clips. Pulsa tu atajo durante una partida.";
    }

    private void OnSearchChanged(AutoSuggestBox sender, AutoSuggestBoxTextChangedEventArgs args) => Render();

    private void OnSortChanged(object sender, SelectionChangedEventArgs e)
    {
        if (IsLoaded)
        {
            Render();
        }
    }

    private async void OnRefresh(object sender, RoutedEventArgs e) => await App.Services.Clips.RefreshAsync();

    private void OnOpenFolder(object sender, RoutedEventArgs e)
    {
        try
        {
            Explorer.OpenFolder(App.Services.ClipsFolder);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or System.ComponentModel.Win32Exception)
        {
            App.Window.ShowToast(ex.Message, InfoBarSeverity.Error);
        }
    }

    private void OnClipClicked(object sender, ItemClickEventArgs e) => ClipActions.Play((ClipItem)e.ClickedItem);

    [WinRT.DynamicWindowsRuntimeCast(typeof(GridViewItem))]
    private async void OnGridKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Delete && FocusManager.GetFocusedElement(XamlRoot) is GridViewItem item
            && Grid_.ItemFromContainer(item) is ClipItem clip)
        {
            e.Handled = true;
            await ClipActions.DeleteAsync(clip);
        }
    }
}
