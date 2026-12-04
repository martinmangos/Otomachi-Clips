using System.Net;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace OtomachiClips.Core.Upload;

/// <summary>Sidecar <c>&lt;stem&gt;.upload.json</c> next to an uploaded clip (ADR-028).</summary>
public sealed record UploadInfo(string Url, string Id, string DeleteToken, string Host, long UploadedAt)
{
    public static string SidecarPath(string clip) => Path.ChangeExtension(clip, "upload.json");

    public static UploadInfo? Read(string clip)
    {
        try
        {
            var info = JsonSerializer.Deserialize(File.ReadAllBytes(SidecarPath(clip)), UploadJson.Default.UploadInfo);
            return string.IsNullOrEmpty(info?.Url) ? null : info;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or JsonException)
        {
            return null;
        }
    }

    public void Write(string clip) =>
        File.WriteAllText(SidecarPath(clip), JsonSerializer.Serialize(this, UploadJson.Default.UploadInfo));

    /// <summary>Removes the local record; the remote file stays.</summary>
    public static void Remove(string clip)
    {
        try
        {
            File.Delete(SidecarPath(clip));
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            Log.Warn($"no se pudo borrar el registro de subida: {e.Message}");
        }
    }
}

public sealed class UploadException(string message, Exception? inner = null) : Exception(message, inner)
{
    internal HttpStatusCode? StatusCode { get; init; }
    internal bool IsTransient { get; init; }
}

internal sealed record MeResponse(string? Subdomain, string? SubdomainDomain);
internal sealed record CreateUpload(string Name, long Size);
internal sealed record CreatedUpload(string UploadId, long ChunkSize, int? Parallel);
internal sealed record UploadStatus(long Offset, long[]? Missing);
internal sealed record UploadResponse(
    [property: JsonRequired] string Id,
    string? Url,
    [property: JsonPropertyName("delete_url")] string? DeleteUrl);

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase, WriteIndented = true)]
[JsonSerializable(typeof(UploadInfo))]
[JsonSerializable(typeof(MeResponse))]
[JsonSerializable(typeof(CreateUpload))]
[JsonSerializable(typeof(CreatedUpload))]
[JsonSerializable(typeof(UploadStatus))]
[JsonSerializable(typeof(UploadResponse))]
internal sealed partial class UploadJson : JsonSerializerContext;
