using System.Globalization;
using System.Text;

namespace OtomachiClips.Core.Settings;

/// <summary>
/// Desktop-only preferences in <c>ui-prefs.txt</c> next to the engine config. The six-line format
/// is kept for compatibility with files written by earlier builds.
/// </summary>
public sealed class UiPrefs
{
    public bool Overlay { get; set; } = true;

    public bool Sound { get; set; } = true;

    /// <summary>0-100.</summary>
    public int SoundVolume { get; set; } = 45;

    /// <summary>Media Host base URL; empty means uploads are not configured.</summary>
    public string UploadHost { get; set; } = "";

    /// <summary>Secret: lives only in this local file. Never log it or show it.</summary>
    public string UploadApiKey { get; set; } = "";

    public bool UploadAuto { get; set; }

    public bool UploadConfigured => UploadHost.Length > 0 && UploadApiKey.Length > 0;

    public override string ToString() =>
        $"UiPrefs(overlay={Overlay}, sound={Sound}, upload_host={UploadHost}, upload_auto={UploadAuto})";

    public static string PathFor(string configPath) =>
        Path.Combine(Path.GetDirectoryName(configPath) ?? "", "ui-prefs.txt");

    public static UiPrefs Parse(string text)
    {
        var prefs = new UiPrefs();
        foreach (var line in text.Split('\n'))
        {
            var separator = line.IndexOf('=', StringComparison.Ordinal);
            if (separator < 0)
            {
                continue;
            }

            var value = line[(separator + 1)..].Trim();
            switch (line[..separator].Trim())
            {
                case "overlay":
                    prefs.Overlay = value != "false";
                    break;
                case "sound":
                    prefs.Sound = value != "false";
                    break;
                case "sound_volume" when byte.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out var volume):
                    prefs.SoundVolume = Math.Min((int)volume, 100);
                    break;
                case "upload_host":
                    prefs.UploadHost = value;
                    break;
                case "upload_api_key":
                    prefs.UploadApiKey = value;
                    break;
                case "upload_auto":
                    prefs.UploadAuto = value == "true";
                    break;
            }
        }

        return prefs;
    }

    public string Serialize()
    {
        // One line per value: a pasted newline must not inject other keys.
        static string OneLine(string value) => value.Replace("\r", "", StringComparison.Ordinal).Replace("\n", "", StringComparison.Ordinal);
        static string Flag(bool value) => value ? "true" : "false";

        return new StringBuilder()
            .Append("overlay=").Append(Flag(Overlay)).Append('\n')
            .Append("sound=").Append(Flag(Sound)).Append('\n')
            .Append("sound_volume=").Append(Math.Clamp(SoundVolume, 0, 100).ToString(CultureInfo.InvariantCulture)).Append('\n')
            .Append("upload_host=").Append(OneLine(UploadHost)).Append('\n')
            .Append("upload_api_key=").Append(OneLine(UploadApiKey)).Append('\n')
            .Append("upload_auto=").Append(Flag(UploadAuto)).Append('\n')
            .ToString();
    }

    /// <summary>Missing or unreadable file: the defaults.</summary>
    public static UiPrefs Load(string path)
    {
        try
        {
            return Parse(File.ReadAllText(path));
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            return new UiPrefs();
        }
    }

    public void Save(string path)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(path))!);
        File.WriteAllText(path, Serialize());
    }
}
