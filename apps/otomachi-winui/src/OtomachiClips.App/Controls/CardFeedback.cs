using CommunityToolkit.WinUI.Controls;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace OtomachiClips.App.Controls;

internal enum FeedbackResult
{
    Working,
    Saved,
    Error,
}

/// <summary>A caption next to each settings card's control, showing the result of its change.</summary>
internal sealed class CardFeedback
{
    private readonly Dictionary<Control, TextBlock> _labels = [];

    /// <summary>
    /// Adds a caption to every card of <paramref name="cards"/>; <paramref name="controlsIn"/> names
    /// the controls inside a card's content that report through it.
    /// </summary>
    public void AddLabels(Panel cards, Func<FrameworkElement, IEnumerable<Control>> controlsIn)
    {
        // Collected first: wrapping changes each card's content.
        foreach (var card in cards.Children.OfType<SettingsCard>().Where(c => c.Content is not null).ToList())
        {
            var content = (FrameworkElement)card.Content;
            var label = NewLabel();
            foreach (var control in controlsIn(content))
            {
                _labels[control] = label;
            }

            // The label goes before whatever the card already holds.
            card.Content = null;
            var row = new Grid();
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            Grid.SetColumn(content, 1);
            row.Children.Add(label);
            row.Children.Add(content);
            card.Content = row;
        }
    }

    private static TextBlock NewLabel()
    {
        var label = new TextBlock
        {
            MaxWidth = 240,
            Margin = new Thickness(0, 0, 12, 0),
            VerticalAlignment = VerticalAlignment.Center,
            TextWrapping = TextWrapping.WrapWholeWords,
            Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"],
            Visibility = Visibility.Collapsed, // takes no room while empty
        };
        AutomationProperties.SetLiveSetting(label, AutomationLiveSetting.Polite);
        return label;
    }

    /// <summary>Shows <paramref name="text"/> by <paramref name="control"/>; "saved" fades on its own.</summary>
    public async void Say(Control control, string text, FeedbackResult result)
    {
        if (!_labels.TryGetValue(control, out var label))
        {
            if (result == FeedbackResult.Error)
            {
                App.Window.ShowToast(text, InfoBarSeverity.Error);
            }

            return;
        }

        label.Text = text;
        label.Visibility = text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        label.Foreground = (Brush)Application.Current.Resources[result switch
        {
            FeedbackResult.Saved => "SystemFillColorSuccessBrush",
            FeedbackResult.Error => "SystemFillColorCriticalBrush",
            _ => "TextFillColorSecondaryBrush",
        }];
        if (result == FeedbackResult.Saved)
        {
            await Task.Delay(2500);
            if (label.Text == text)
            {
                label.Text = "";
                label.Visibility = Visibility.Collapsed;
            }
        }
    }
}
