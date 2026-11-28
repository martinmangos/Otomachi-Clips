using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.Controls;

/// <summary>
/// One choice among a few, each a card with a radio button, its name, an optional tag and what it
/// means (ADR-034).
/// </summary>
public sealed partial class ChoiceList : UserControl
{
    private readonly StackPanel _cards = new() { Spacing = 4 };
    private readonly List<RadioButton> _buttons = [];
    // Kept here rather than in Tag: Native AOT may not hand XAML objects back as their own type.
    private readonly Dictionary<RadioButton, string> _values = [];
    private readonly string _group = Guid.NewGuid().ToString("N");
    private IReadOnlyList<Choice> _shown = [];
    private bool _drawing;

    public ChoiceList()
    {
        Content = _cards;
        HorizontalContentAlignment = HorizontalAlignment.Stretch;
        IsTabStop = false;
    }

    /// <summary>The user chose another card.</summary>
    public event Action<string>? Picked;

    /// <summary>Draws <paramref name="choices"/>; does not raise <see cref="Picked"/>.</summary>
    public void Show(IReadOnlyList<Choice> choices, string selected)
    {
        _drawing = true;
        try
        {
            if (!choices.SequenceEqual(_shown))
            {
                _shown = choices;
                Rebuild();
            }

            foreach (var button in _buttons)
            {
                button.IsChecked = _values[button] == selected;
            }
        }
        finally
        {
            _drawing = false;
        }
    }

    private void Rebuild()
    {
        _cards.Children.Clear();
        _buttons.Clear();
        _values.Clear();
        foreach (var choice in _shown)
        {
            var button = new RadioButton
            {
                GroupName = _group,
                IsEnabled = choice.Enabled,
                MinWidth = 0,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Content = Describe(choice),
            };
            AutomationProperties.SetName(button, $"{choice.Title}. {choice.Tag}. {choice.Description}");
            var value = choice.Value;
            button.Checked += (_, _) => OnChecked(value);
            _buttons.Add(button);
            _values[button] = value;

            // The radio button adds 6 px above its content and none below: 12 px on both sides.
            var card = new Grid { Padding = new Thickness(15, 5, 15, 11), Style = Resource("CardStyle") };
            card.Children.Add(button);
            _cards.Children.Add(card);
        }
    }

    private static StackPanel Describe(Choice choice)
    {
        var heading = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        heading.Children.Add(new TextBlock { Text = choice.Title, Style = Resource("BodyStrongTextBlockStyle") });
        if (choice.Tag.Length > 0)
        {
            heading.Children.Add(new Border
            {
                Padding = new Thickness(8, 1, 8, 1),
                VerticalAlignment = VerticalAlignment.Center,
                CornerRadius = new CornerRadius(8),
                Background = (Brush)Application.Current.Resources["SubtleFillColorSecondaryBrush"],
                Child = new TextBlock
                {
                    Text = choice.Tag,
                    Style = Resource("CaptionTextBlockStyle"),
                    Foreground = (Brush)Application.Current.Resources["AccentTextFillColorPrimaryBrush"],
                },
            });
        }

        var content = new StackPanel { Spacing = 2 };
        content.Children.Add(heading);
        content.Children.Add(new TextBlock
        {
            Text = choice.Description,
            Style = Resource("CaptionStyle"),
            TextWrapping = TextWrapping.WrapWholeWords,
        });
        return content;
    }

    private void OnChecked(string value)
    {
        if (!_drawing)
        {
            Picked?.Invoke(value);
        }
    }

    private static Style Resource(string key) => (Style)Application.Current.Resources[key];
}
