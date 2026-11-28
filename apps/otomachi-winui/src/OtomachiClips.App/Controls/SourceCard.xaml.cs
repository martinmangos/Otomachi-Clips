using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.App.ViewModels;

namespace OtomachiClips.App.Controls;

public sealed partial class SourceCard : UserControl
{
    public static readonly DependencyProperty ItemProperty = DependencyProperty.Register(
        nameof(Item), typeof(SourceItem), typeof(SourceCard), new PropertyMetadata(null));

    public SourceCard() => InitializeComponent();

    public SourceItem? Item
    {
        get => (SourceItem?)GetValue(ItemProperty);
        set => SetValue(ItemProperty, value);
    }
}
