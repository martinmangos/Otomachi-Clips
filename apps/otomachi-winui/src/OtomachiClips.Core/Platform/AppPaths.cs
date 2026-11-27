namespace OtomachiClips.Core.Platform;

/// <summary>
/// Where things live, with the same defaults and environment overrides as the engine and the Tauri app.
/// </summary>
public sealed record AppPaths(string PipeName, string DatabasePath, string ConfigPath)
{
    public string UiPrefsPath => Settings.UiPrefs.PathFor(ConfigPath);

    public string LogDirectory => Path.Combine(Path.GetDirectoryName(ConfigPath)!, "logs");

    /// <summary><c>%USERPROFILE%\Videos\OtomachiClips</c>.</summary>
    public static string DefaultClipDir => Path.Combine(
        Environment.GetEnvironmentVariable("USERPROFILE") ?? Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
        "Videos",
        "OtomachiClips");

    private static string RoamingDir =>
        Environment.GetEnvironmentVariable("APPDATA") ?? Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);

    public static AppPaths FromEnvironment()
    {
        static string Or(string variable, string fallback) =>
            Environment.GetEnvironmentVariable(variable) is { Length: > 0 } value ? value : fallback;

        return new AppPaths(
            Or("OTOMACHI_PIPE", Engine.EngineClient.DefaultPipeName),
            Path.GetFullPath(Or("OTOMACHI_DB", Path.Combine(DefaultClipDir, "clips.db"))),
            Path.GetFullPath(Or("OTOMACHI_CONFIG", Path.Combine(RoamingDir, "OtomachiClips", "config.toml"))));
    }

    /// <summary>
    /// Renames the pre-rename <c>ClipCore</c> folders. Never copies or deletes; the engine rewrites
    /// the paths stored in the database.
    /// </summary>
    public static void MigrateLegacyDirs() => MigrateDirs(
    [
        (Path.Combine(RoamingDir, "ClipCore"), Path.Combine(RoamingDir, "OtomachiClips")),
        (Path.Combine(Path.GetDirectoryName(DefaultClipDir)!, "ClipCore"), DefaultClipDir),
    ]);

    internal static void MigrateDirs(IEnumerable<(string Old, string New)> pairs)
    {
        foreach (var (old, renamed) in pairs)
        {
            if (!Directory.Exists(old) || Directory.Exists(renamed))
            {
                continue;
            }

            try
            {
                Directory.Move(old, renamed);
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException)
            {
                Log.Warn($"no se pudo mover {old} a {renamed}: {e.Message}");
            }
        }
    }
}
