using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.ViewModels;

namespace OtomachiClips.App.Controls;

public sealed partial class ClipCard : UserControl
{
    public static readonly DependencyProperty ItemProperty =
        DependencyProperty.Register(nameof(Item), typeof(ClipItem), typeof(ClipCard), new PropertyMetadata(null));

    public ClipCard()
    {
        InitializeComponent();
        ContextFlyout = Actions; // right click and the keyboard menu key show the same actions
    }

    public ClipItem? Item
    {
        get => (ClipItem?)GetValue(ItemProperty);
        set => SetValue(ItemProperty, value);
    }

    private void OnActionsOpening(object? sender, object e) => ClipActions.Fill(Actions, Item);
}
