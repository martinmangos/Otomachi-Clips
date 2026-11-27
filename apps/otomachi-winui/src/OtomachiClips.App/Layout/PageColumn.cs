using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Foundation;

namespace OtomachiClips.App.Layout;

/// <summary>The one horizontal measure every page shares, so their edges line up exactly.</summary>
public static class PageMetrics
{
    public const double MaxWidth = 1000;
    private const double WideGutter = 56;
    private const double NarrowGutter = 24;
    private const double NarrowBelow = 800;

    /// <summary>Space at each side of the column for a page of this width: always the same on both sides.</summary>
    public static double Gutter(double pageWidth)
    {
        var minimum = pageWidth >= NarrowBelow ? WideGutter : NarrowGutter;
        return Math.Max(minimum, Math.Floor((pageWidth - MaxWidth) / 2));
    }
}

/// <summary>Stacks its children in the shared page column, centered between two equal gutters.</summary>
public sealed partial class PageColumn : Panel
{
    protected override Size MeasureOverride(Size availableSize)
    {
        var pageWidth = double.IsInfinity(availableSize.Width) ? PageMetrics.MaxWidth : availableSize.Width;
        var width = Math.Max(0, pageWidth - 2 * PageMetrics.Gutter(pageWidth));
        double height = 0;
        foreach (var child in Children)
        {
            child.Measure(new Size(width, double.PositiveInfinity));
            height += child.DesiredSize.Height;
        }

        return new Size(pageWidth, height);
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        var gutter = PageMetrics.Gutter(finalSize.Width);
        var width = Math.Max(0, finalSize.Width - 2 * gutter);
        double top = 0;
        foreach (var child in Children)
        {
            var height = child.DesiredSize.Height;
            child.Arrange(new Rect(gutter, top, width, height));
            top += height;
        }

        return finalSize;
    }
}
