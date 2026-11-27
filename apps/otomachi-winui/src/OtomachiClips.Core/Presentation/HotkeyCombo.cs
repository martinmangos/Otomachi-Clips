namespace OtomachiClips.Core.Presentation;

/// <summary>Builds the combination text the engine understands ("Ctrl+Shift+F9") from key codes.</summary>
public static class HotkeyCombo
{
    /// <summary>A-Z, 0-9 or F1-F24 from a Windows virtual-key code; null for anything else.</summary>
    public static string? KeyName(int virtualKey) => virtualKey switch
    {
        >= 'A' and <= 'Z' or >= '0' and <= '9' => ((char)virtualKey).ToString(),
        >= 0x70 and <= 0x87 => $"F{virtualKey - 0x6F}",
        _ => null,
    };

    /// <summary>Shift, Ctrl, Alt or Windows keys, either side.</summary>
    public static bool IsModifier(int virtualKey) => virtualKey is 0x10 or 0x11 or 0x12 or 0x5B or 0x5C or (>= 0xA0 and <= 0xA5);

    public static string Combine(bool control, bool alt, bool shift, bool windows, string key)
    {
        var parts = new List<string>(5);
        if (control)
        {
            parts.Add("Ctrl");
        }

        if (alt)
        {
            parts.Add("Alt");
        }

        if (shift)
        {
            parts.Add("Shift");
        }

        if (windows)
        {
            parts.Add("Win");
        }

        parts.Add(key);
        return string.Join('+', parts);
    }
}
