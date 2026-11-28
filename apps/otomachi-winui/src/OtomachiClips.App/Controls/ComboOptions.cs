using Microsoft.UI.Xaml.Controls;

namespace OtomachiClips.App.Controls;

/// <summary>Combo boxes of (value, label) options: the value travels in the item's tag.</summary>
internal static class ComboOptions
{
    /// <summary>
    /// Shows <paramref name="options"/> with <paramref name="selected"/> chosen. A selection missing
    /// from them is added as <paramref name="missingLabel"/>, when given.
    /// </summary>
    public static void Fill(ComboBox box, IEnumerable<(string Value, string Label)> options, string selected, string? missingLabel = null)
    {
        var list = options.ToList();
        if (list.All(o => o.Value != selected) && missingLabel is not null)
        {
            list.Add((selected, missingLabel));
        }

        // Rebuilding closes an open drop-down: only do it when something changed.
        var items = box.Items.Cast<ComboBoxItem>().ToList();
        if (!items.Select(i => ((string)i.Tag, (string)i.Content)).SequenceEqual(list))
        {
            box.Items.Clear();
            foreach (var (value, label) in list)
            {
                box.Items.Add(new ComboBoxItem { Tag = value, Content = label });
            }
        }

        box.SelectedItem = box.Items.Cast<ComboBoxItem>().FirstOrDefault(i => (string)i.Tag == selected);
    }

    public static string? Selected(ComboBox box) => (box.SelectedItem as ComboBoxItem)?.Tag as string;
}
