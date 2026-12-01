namespace OtomachiClips.Core.Presentation;

/// <summary>
/// What a person is told for the engine's errors they can do something about, in plain words
/// (ADR-034). Any other message passes as it is.
/// </summary>
public static class ErrorText
{
    private const string NoWindow = "no visible window for process ";
    private const string NoEncoder = "no usable hardware";

    private const string CannotEncode =
        "No se pudo preparar la grabación de lo que elegiste. Elige otra cosa con «Cambiar» " +
        "o prueba otro formato de video en Ajustes.";

    /// <summary>The program a message says has no window on screen; null for any other message.</summary>
    public static string? AwaitedProgram(string message)
    {
        var at = message.IndexOf(NoWindow, StringComparison.Ordinal);
        if (at < 0)
        {
            return null;
        }

        var rest = message[(at + NoWindow.Length)..];
        var end = rest.IndexOf(".exe", StringComparison.OrdinalIgnoreCase);
        return SourceCatalog.FileStem(end < 0 ? rest.Trim() : rest[..(end + 4)]);
    }

    /// <summary>For a request the engine turned down: nothing changed.</summary>
    public static string Rejected(string message) =>
        AwaitedProgram(message) is { } program
            ? $"No se ve ninguna ventana de {program}. Ábrela, o restáurala si está minimizada, " +
              "y vuelve a intentarlo."
            : Known(message);

    /// <summary>
    /// For what the engine's status carries. Waiting for a program is not an error: it starts by
    /// itself.
    /// </summary>
    public static (bool IsError, string Text) Status(string message) =>
        AwaitedProgram(message) is { } program
            ? (false, $"No se está grabando: no se ve ninguna ventana de {program}. Empezará cuando " +
                      "abras o restaures una. También puedes elegir otra cosa con «Cambiar».")
            : (true, Known(message));

    private static string Known(string message) =>
        message.Contains(NoEncoder, StringComparison.Ordinal) ? CannotEncode : message;
}
