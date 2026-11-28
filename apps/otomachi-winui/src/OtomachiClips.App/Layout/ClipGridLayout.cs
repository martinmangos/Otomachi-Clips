using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace OtomachiClips.App.Layout;

/// <summary>
/// Sizes the cells of a clip grid so the cards always fill the row exactly: the first card starts on
/// the column's left edge and the last one ends on its right edge.
/// </summary>
/// <remarks>
/// Each cell is a card plus a <see cref="Gap"/> to its right and below, so the grid must extend one
/// gap past the column on the right (negative margin or a smaller right padding).
/// </remarks>
internal static class ClipGridLayout
{
    public const double Gap = 12;

    /// <summary>The fixed-height text area under the thumbnail (see <c>ClipCard.xaml</c>).</summary>
    private const double InfoHeight = 60;

    private const double ClipCardWidth = 232;

    // Native AOT: without the attribute Windows hands back a plain Panel and the cast silently fails.
    [WinRT.DynamicWindowsRuntimeCast(typeof(ItemsWrapGrid))]
    public static void Attach(GridView grid, Action<int>? columnsChanged = null, double minCardWidth = ClipCardWidth)
    {
        var columns = 0;
        void Update()
        {
            var usable = grid.ActualWidth - grid.Padding.Left - grid.Padding.Right;
            if (usable <= Gap || grid.ItemsPanelRoot is not ItemsWrapGrid panel)
            {
                return;
            }

            var count = Math.Max(1, (int)(usable / (minCardWidth + Gap)));
            // A hair under the exact share, so rounding never pushes the last card to a new row.
            var cell = Math.Floor((usable / count) * 100) / 100;
            var card = cell - Gap;
            panel.ItemWidth = cell;
            panel.ItemHeight = Math.Round((card - 2) * 9 / 16) + InfoHeight + 2 + Gap;
            if (count != columns)
            {
                columns = count;
                columnsChanged?.Invoke(count);
            }
        }

        grid.SizeChanged += (_, _) => Update();
        grid.Loaded += (_, _) => Update();
        grid.LayoutUpdated += (_, _) =>
        {
            // The panel only exists once the first items arrive.
            if (grid.ItemsPanelRoot is ItemsWrapGrid { ItemWidth: double.NaN })
            {
                Update();
            }
        };
    }
}
