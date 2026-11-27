using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Shapes;

namespace OtomachiClips.App.Controls;

public enum DotState
{
    Off,
    Warning,
    On,
}

/// <summary>Picks the dot's color through styles, so it follows the theme.</summary>
internal static class StatusDot
{
    public static void Set(Ellipse dot, DotState state)
    {
        var style = (Style)Application.Current.Resources[state switch
        {
            DotState.On => "DotOnStyle",
            DotState.Warning => "DotWarningStyle",
            _ => "DotOffStyle",
        }];
        if (!ReferenceEquals(dot.Style, style))
        {
            dot.Style = style; // only on a real change, to avoid needless redraws
        }
    }
}
