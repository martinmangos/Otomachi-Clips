namespace OtomachiClips.Core.Platform;

/// <summary>
/// Where things live, with the same defaults and environment overrides as the engine.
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
}
