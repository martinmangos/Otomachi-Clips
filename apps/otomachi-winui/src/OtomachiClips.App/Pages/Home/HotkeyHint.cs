using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Presentation;

namespace OtomachiClips.App.Pages.Home;

/// <summary>"[Ctrl] [Mayús] [F9] guarda el último minuto", with the shortcut drawn as keys.</summary>
internal sealed class HotkeyHint(StackPanel row)
{
    private string _shown = "\0";

    public void Show(EngineStatus? status)
    {
        var keys = status is { HotkeyRegistered: true } ? HomeText.Keys(status.Hotkey) : [];
        var effect = keys.Count > 0 ? $"guarda los últimos {Format.Duration(status!.ReplayDurationSeconds)}" : "";
        var signature = $"{string.Join('+', keys)}|{effect}";
        if (signature == _shown)
        {
            return; // unchanged on most polls
        }

        _shown = signature;
        row.Children.Clear();
        row.Visibility = keys.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        foreach (var key in keys)
        {
            row.Children.Add(new Border
            {
                Style = Resource("KeycapStyle"),
                Child = new TextBlock { Text = key, Style = Resource("CaptionTextBlockStyle"), HorizontalAlignment = HorizontalAlignment.Center },
            });
        }

        if (keys.Count > 0)
        {
            row.Children.Add(new TextBlock
            {
                Text = effect,
                Margin = new Thickness(4, 0, 0, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Style = Resource("CaptionStyle"),
            });
            AutomationProperties.SetName(row, $"Atajo {string.Join(" más ", keys)}: {effect}");
        }
    }

    private static Style Resource(string key) => (Style)Application.Current.Resources[key];
}
