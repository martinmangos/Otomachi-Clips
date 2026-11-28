using OtomachiClips.Core.Engine;

namespace OtomachiClips.Core.Presentation;

/// <summary>How a capture source is written: a name and what to know about it.</summary>
public sealed record SourceText(string Title, string Subtitle);

/// <summary>Words for the things that can be recorded (ADR-034).</summary>
public static class SourceCatalog
{
    public const string AutoTitle = "Juego automático";

    public const string PrimaryTitle = "Pantalla principal";

    public const string AutoSubtitle = "El juego que tengas a pantalla completa";

    /// <summary>Program name shown when Windows gives none: <c>game.exe</c> → <c>Game</c>.</summary>
    public static string FileStem(string executable)
    {
        var name = executable[(executable.LastIndexOfAny(['\\', '/']) + 1)..];
        if (name.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
        {
            name = name[..^4];
        }

        return name.Length == 0 ? executable : char.ToUpperInvariant(name[0]) + name[1..];
    }

    public static bool IsScreen(CaptureSource source) => source.Kind == "Monitor";

    /// <param name="appName">The program's display name, when known.</param>
    public static SourceText Describe(CaptureSource source, string? appName)
    {
        if (IsScreen(source))
        {
            var facts = new List<string>();
            if (source.Primary)
            {
                facts.Add("Principal");
            }

            if (source.Resolution is [var width, var height])
            {
                facts.Add($"{width}×{height}");
            }

            // A laptop panel names itself with a part number.
            if (source.Internal)
            {
                facts.Add("Pantalla integrada");
            }
            else if (source.Model is { Length: > 0 } model)
            {
                facts.Add(model);
            }

            return new SourceText(source.Name, string.Join(" · ", facts));
        }

        var program = appName is { Length: > 0 } ? appName : FileStem(ProgramOf(source.Id) ?? source.Name);
        var window = source.Name.Equals(program, StringComparison.OrdinalIgnoreCase) ? "Abierto ahora" : source.Name;
        return new SourceText(program, window);
    }

    /// <summary>The configured source, also when it is not running right now.</summary>
    public static SourceText DescribeId(string? id, IReadOnlyList<CaptureSource> sources, Func<CaptureSource, string?> appName)
    {
        if (id == Format.AutoSourceId)
        {
            return new SourceText(AutoTitle, AutoSubtitle);
        }

        if (id == Format.PrimarySourceId)
        {
            return DescribePrimary(sources);
        }

        if (sources.FirstOrDefault(s => s.Id == id) is { } found)
        {
            return Describe(found, appName(found));
        }

        if (ProgramOf(id) is { } program)
        {
            return new SourceText(FileStem(program), "Está cerrado: se grabará cuando lo abras");
        }

        return id is { Length: > 0 }
            ? new SourceText("No disponible", "Elige otra cosa para grabar")
            : new SourceText("Sin elegir", "Elige qué quieres grabar");
    }

    /// <summary>"Pantalla principal", saying which screen that is right now.</summary>
    private static SourceText DescribePrimary(IReadOnlyList<CaptureSource> sources)
    {
        var now = sources.FirstOrDefault(s => IsScreen(s) && s.Primary);
        return new SourceText(
            PrimaryTitle,
            now is null
                ? "La que tengas como principal en Windows"
                : $"Ahora: {now.Name} · {Describe(now with { Primary = false }, null).Subtitle}");
    }

    private static string? ProgramOf(string? id) =>
        id is not null && id.StartsWith("process:", StringComparison.Ordinal) ? id[8..] : null;
}
