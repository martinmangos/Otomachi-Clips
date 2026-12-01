using System.Text.RegularExpressions;

namespace OtomachiClips.Core.Diagnostics;

/// <summary>What identifies this PC or its owner, or opens something of theirs.</summary>
/// <param name="Folders">Folders the user chose: their names are theirs.</param>
/// <param name="Secrets">Keys and servers, hidden wherever they appear.</param>
public sealed record PrivateValues(
    string UserProfile,
    string UserName,
    string MachineName,
    IReadOnlyList<string> Folders,
    IReadOnlyList<string> Secrets);

/// <summary>
/// Takes private things out of text that is going into a report (ADR-050). It works line by line on
/// free text, so where it cannot tell where something ends it hides the rest of the line.
/// </summary>
public sealed partial class Redactor(PrivateValues values)
{
    private const string HiddenTitle = "(título oculto)";

    public string Line(string line)
    {
        foreach (var secret in values.Secrets.Where(s => s.Length >= 4))
        {
            line = line.Replace(secret, "<oculto>", StringComparison.OrdinalIgnoreCase);
        }

        // A window's title can be a chat or a document, and nothing marks where it ends.
        if (TitleStart().Match(line) is { Success: true } title)
        {
            line = line[..(title.Index + title.Length)] + HiddenTitle;
        }

        line = Address().Replace(line, "<dirección oculta>");
        line = Email().Replace(line, "<correo oculto>");

        // "D:\" alone would hide every path on that drive without saying anything more.
        foreach (var folder in values.Folders.Where(f => f.Length > 3))
        {
            line = ReplacePath(line, folder, "<carpeta de clips>");
        }

        if (values.UserProfile.Length > 3)
        {
            line = ReplacePath(line, values.UserProfile, "%USERPROFILE%");
        }

        line = OtherUser().Replace(line, "<usuario>");
        line = OtherPath().Replace(line, "<ruta oculta>");
        line = NetworkPath().Replace(line, "<ruta de red oculta>");
        line = ReplaceWord(line, values.UserName, "<usuario>");
        return ReplaceWord(line, values.MachineName, "<equipo>");
    }

    public string Text(string text) =>
        string.Join('\n', text.Split('\n').Select(line => Line(line.TrimEnd('\r'))));

    /// <summary>As written in a path, in a quoted string and with forward slashes.</summary>
    private static string ReplacePath(string line, string path, string with)
    {
        path = path.TrimEnd('\\', '/');
        string[] forms =
        [
            path.Replace(@"\", @"\\", StringComparison.Ordinal),
            path,
            path.Replace('\\', '/'),
        ];
        foreach (var form in forms)
        {
            line = line.Replace(form, with, StringComparison.OrdinalIgnoreCase);
        }

        return line;
    }

    /// <summary>Short names would hide parts of ordinary words.</summary>
    private static string ReplaceWord(string line, string word, string with) =>
        word.Length < 3
            ? line
            : Regex.Replace(
                line,
                $"(?<![A-Za-z0-9]){Regex.Escape(word)}(?![A-Za-z0-9])",
                with,
                RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);

    // "window:TITLE" (not "replay_window:" nor a "window::" path), the debug form of a window
    // source, and the capture's own message.
    [GeneratedRegex(@"(?<![A-Za-z0-9_])window:(?!:)|Window \{|window not found: ", RegexOptions.IgnoreCase)]
    private static partial Regex TitleStart();

    [GeneratedRegex(@"\b(?:https?|wss?|ftp)://[^\s""'<>]+", RegexOptions.IgnoreCase)]
    private static partial Regex Address();

    [GeneratedRegex(@"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}")]
    private static partial Regex Email();

    [GeneratedRegex(@"(?<=(?:\\{1,2}|/)Users(?:\\{1,2}|/))[^\\/""'<>:*?|\r\n]+", RegexOptions.IgnoreCase)]
    private static partial Regex OtherUser();

    // Any other path on a drive, except Windows' own folders and the profiles handled above.
    [GeneratedRegex(
        @"(?<![A-Za-z0-9])[A-Z]:(?:\\{1,2}|/)(?!(?:Windows|Program Files|Users)(?![A-Za-z]))[^""'<>|\r\n]*",
        RegexOptions.IgnoreCase)]
    private static partial Regex OtherPath();

    // \\server\share, but not \\.\pipe nor the doubled backslashes inside a quoted path.
    [GeneratedRegex(@"(?<=^|[\s=(""'])\\\\[A-Za-z0-9_$-][A-Za-z0-9_.$-]*\\[^""'<>|\r\n]*")]
    private static partial Regex NetworkPath();
}
