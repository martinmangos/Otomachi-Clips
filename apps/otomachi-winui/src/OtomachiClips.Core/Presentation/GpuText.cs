using OtomachiClips.Core.Engine;

namespace OtomachiClips.Core.Presentation;

/// <summary>What a person reads about the GPU that records, on a PC with two (ADR-053).</summary>
public static class GpuText
{
    public const string Failed =
        "La tarjeta de alto rendimiento falló al grabar, así que se usa la otra. Se volverá a " +
        "intentar cuando reinicies el equipo.";

    public static IReadOnlyList<(string Value, string Label)> Choices { get; } =
    [
        ("auto", "Automática (recomendada)"),
        ("power_saving", "La de ahorro de energía"),
        ("high_performance", "La de alto rendimiento"),
    ];

    public static string Description(CaptureGpu gpu) =>
        $"Ahora: {gpu.Name}. Al cambiar se vacía la memoria.";
}
