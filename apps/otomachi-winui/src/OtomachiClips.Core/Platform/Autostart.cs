using Microsoft.Win32;

namespace OtomachiClips.Core.Platform;

/// <summary>"Start with Windows" through <c>HKCU\...\CurrentVersion\Run</c>.</summary>
/// <param name="executable">The app to start.</param>
/// <param name="valueName">Registry value; tests use a throwaway name.</param>
public sealed class Autostart(string executable, string valueName = Autostart.DefaultValueName)
{
    public const string DefaultValueName = "OtomachiClips";

    /// <summary>Passed at logon so the app starts in the tray without a window.</summary>
    public const string BackgroundArgument = "--background";

    private const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string LegacyValueName = "ClipCore";

    private string Command => $"\"{executable}\" {BackgroundArgument}";

    /// <summary>True only when Windows will start <i>this</i> app: a value left by another build counts as off.</summary>
    public bool IsEnabled
    {
        get
        {
            using var key = Registry.CurrentUser.OpenSubKey(RunKey);
            return key?.GetValue(valueName) is string command
                && command.StartsWith($"\"{executable}\"", StringComparison.OrdinalIgnoreCase);
        }
    }

    public void SetEnabled(bool enabled)
    {
        using var key = Registry.CurrentUser.CreateSubKey(RunKey);
        if (enabled)
        {
            key.SetValue(valueName, Command, RegistryValueKind.String);
        }
        else
        {
            key.DeleteValue(valueName, throwOnMissingValue: false);
        }
    }

    /// <summary>Moves the pre-rename <c>ClipCore</c> value. The new one is written before the old one goes.</summary>
    public void MigrateLegacy()
    {
        using var key = Registry.CurrentUser.OpenSubKey(RunKey, writable: true);
        if (key?.GetValue(LegacyValueName) is null)
        {
            return;
        }

        SetEnabled(true);
        key.DeleteValue(LegacyValueName, throwOnMissingValue: false);
    }
}
