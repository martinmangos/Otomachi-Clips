using CommunityToolkit.Mvvm.ComponentModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.ViewModels;

/// <summary>One thing that can be recorded, as shown by the picker.</summary>
public sealed partial class SourceItem(string id, SourceText text, string glyph) : ObservableObject
{
    private const string Loading = "Cargando vista previa…";

    public string Id { get; } = id;

    public string Title { get; } = text.Title;

    public string Subtitle { get; } = text.Subtitle;

    /// <summary>Shown while there is no preview or icon.</summary>
    public string Glyph { get; } = glyph;

    public string? AppPath { get; init; }

    /// <summary>Nothing to picture until it is restored.</summary>
    public bool Minimized { get; init; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(PlaceholderVisibility))]
    public partial ImageSource? Preview { get; set; }

    [ObservableProperty]
    [NotifyPropertyChangedFor(nameof(IconGlyphVisibility))]
    public partial ImageSource? Icon { get; set; }

    [ObservableProperty]
    public partial string Placeholder { get; set; } = Loading;

    public Visibility PlaceholderVisibility => Preview is null ? Visibility.Visible : Visibility.Collapsed;

    public Visibility IconGlyphVisibility => Icon is null ? Visibility.Visible : Visibility.Collapsed;

    /// <summary>What screen readers announce for the card.</summary>
    public override string ToString() => $"{Title}. {Subtitle}";
}
