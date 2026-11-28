using Microsoft.UI.Input;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using OtomachiClips.App.Controls;
using OtomachiClips.Core.Presentation;
using Windows.System;
using Windows.UI.Core;

namespace OtomachiClips.App.Pages.Settings;

/// <summary>The button that records a new save hotkey from the keyboard.</summary>
internal sealed class HotkeyCapture(
    Button button,
    CardFeedback feedback,
    Func<string?> configured,
    Func<string, Task> apply)
{
    private bool _capturing;

    /// <summary>Shows the configured hotkey, unless a new one is being typed.</summary>
    public void ShowConfigured()
    {
        if (!_capturing)
        {
            var keys = HomeText.Keys(configured());
            button.Content = keys.Count > 0 ? string.Join(" + ", keys) : "Sin atajo";
        }
    }

    public void Start()
    {
        _capturing = true;
        button.Content = "Pulsa la combinación…";
        feedback.Say(button, "", FeedbackResult.Working);
    }

    public void Cancel()
    {
        if (_capturing)
        {
            _capturing = false;
            ShowConfigured();
        }
    }

    public async Task KeyDownAsync(KeyRoutedEventArgs e)
    {
        if (!_capturing)
        {
            return;
        }

        // Tab keeps moving the focus; every other key stays here.
        e.Handled = e.Key != VirtualKey.Tab;
        if (e.Key is VirtualKey.Tab or VirtualKey.Escape)
        {
            Cancel();
            return;
        }

        if (Combination((int)e.Key) is { } combo)
        {
            _capturing = false;
            button.Content = combo;
            await apply(combo);
        }
    }

    /// <summary>The combination ending in <paramref name="code"/>, saying why when it is not valid yet.</summary>
    private string? Combination(int code)
    {
        if (HotkeyCombo.IsModifier(code))
        {
            return null;
        }

        if (HotkeyCombo.KeyName(code) is not { } key)
        {
            feedback.Say(button, "Tecla no válida: usa A-Z, 0-9 o F1-F24.", FeedbackResult.Error);
            return null;
        }

        var control = IsDown(VirtualKey.Control);
        var alt = IsDown(VirtualKey.Menu);
        var shift = IsDown(VirtualKey.Shift);
        var windows = IsDown(VirtualKey.LeftWindows) || IsDown(VirtualKey.RightWindows);
        if (!(control || alt || shift || windows))
        {
            feedback.Say(button, "Añade Ctrl, Alt, Mayús o Win.", FeedbackResult.Error);
            return null;
        }

        return HotkeyCombo.Combine(control, alt, shift, windows, key);
    }

    private static bool IsDown(VirtualKey key) =>
        InputKeyboardSource.GetKeyStateForCurrentThread(key).HasFlag(CoreVirtualKeyStates.Down);
}
