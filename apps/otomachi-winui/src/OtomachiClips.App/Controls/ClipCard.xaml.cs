using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using OtomachiClips.App.ViewModels;

namespace OtomachiClips.App.Controls;

public sealed partial class ClipCard : UserControl
{
    public static readonly DependencyProperty ItemProperty =
        DependencyProperty.Register(nameof(Item), typeof(ClipItem), typeof(ClipCard), new PropertyMetadata(null, OnItemChanged));

    public ClipCard()
    {
        InitializeComponent();
        ContextFlyout = Actions; // right click and the keyboard menu key show the same actions
        Loaded += (_, _) => UpdateThumbnail();
        Unloaded += (_, _) => Thumbnail.Source = null;
    }

    private static void OnItemChanged(DependencyObject sender, DependencyPropertyChangedEventArgs args)
    {
        if (sender is ClipCard { IsLoaded: true } card)
        {
            card.UpdateThumbnail();
        }
    }

    private void UpdateThumbnail()
    {
        var path = Path.ChangeExtension(Item?.File, ".jpg");
        Thumbnail.Source = path is not null && File.Exists(path)
            ? new BitmapImage { DecodePixelWidth = 480, UriSource = new Uri(path) }
            : null;
    }

    public ClipItem? Item
    {
        get => (ClipItem?)GetValue(ItemProperty);
        set => SetValue(ItemProperty, value);
    }

    private void OnActionsOpening(object? sender, object e) => ClipActions.Fill(Actions, Item);
}
