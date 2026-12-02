namespace OtomachiClips.Core.Presentation;

/// <summary>
/// What a person is told for the engine's errors they can do something about, in plain words
/// (ADR-034). Any other message passes as it is.
/// </summary>
public static class ErrorText
{
    private const string NoWindow = "no visible window for process ";
    private const string NoEncoder = "no usable hardware";
    private const string EmptyMemory = "replay buffer is empty";
    private const string NoFirstFrame = "no keyframe in the requested range";

    private const string Behind = "the recording falls behind";

    // The GPU is the game's and the recording's at once: what to give up is the person's call.
    private const string RecordingBehind =
        "La grabación se está entrecortando porque la tarjeta gráfica está al límite. Prueba la " +
        "calidad «Ligera» (30 FPS) en Ajustes, o baja los gráficos o limita los FPS del juego.";

    // Also what the shortcut gets with recording off.
    private const string NothingYet =
        "Todavía no hay video para guardar. Comprueba que la grabación esté activada y espera " +
        "unos segundos.";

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

    /// <summary>A save asked for before there was any video: it works a moment later.</summary>
    public static bool IsNothingToSaveYet(string message) =>
        message.Contains(EmptyMemory, StringComparison.Ordinal) ||
        message.Contains(NoFirstFrame, StringComparison.Ordinal);

    /// <summary>A problem the recording has while it runs, in plain words; others pass as they are.</summary>
    public static string Warning(string message) =>
        message.Contains(Behind, StringComparison.Ordinal) ? RecordingBehind : message;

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
        message.Contains(NoEncoder, StringComparison.Ordinal) ? CannotEncode
        : IsNothingToSaveYet(message) ? NothingYet
        : message;
}
