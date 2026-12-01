using System.Buffers.Binary;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization.Metadata;

namespace OtomachiClips.Core.Engine;

/// <summary>
/// Frames and messages of the pipe protocol: <c>[u32 big-endian length][UTF-8 JSON]</c>.
/// <c>message_type</c> is externally tagged: a string for unit variants, else <c>{"Variant": body}</c>.
/// </summary>
internal static class Wire
{
    public const int MaxFrameLength = 16 * 1024 * 1024;

    public static byte[] Request(ulong sequence, string variant, JsonNode? body = null)
    {
        JsonNode type = body is null ? JsonValue.Create(variant) : new JsonObject { [variant] = body };
        var message = new JsonObject { ["sequence_id"] = sequence, ["message_type"] = type };
        var json = Encoding.UTF8.GetBytes(message.ToJsonString());
        var frame = new byte[4 + json.Length];
        BinaryPrimitives.WriteUInt32BigEndian(frame, (uint)json.Length);
        json.CopyTo(frame, 4);
        return frame;
    }

    public static async Task<byte[]> ReadFrameAsync(Stream stream, CancellationToken cancel)
    {
        var header = new byte[4];
        await stream.ReadExactlyAsync(header, cancel).ConfigureAwait(false);
        var length = BinaryPrimitives.ReadUInt32BigEndian(header);
        if (length > MaxFrameLength)
        {
            throw new EngineException($"respuesta del motor demasiado grande ({length} bytes)");
        }

        var body = new byte[length];
        await stream.ReadExactlyAsync(body, cancel).ConfigureAwait(false);
        return body;
    }

    /// <summary>Parses a response of the expected variant. An <c>ErrorResponse</c> throws with the engine's text.</summary>
    public static T Response<T>(byte[] json, string expected, JsonTypeInfo<T> typeInfo)
    {
        try
        {
            using var document = JsonDocument.Parse(json);
            var type = document.RootElement.GetProperty("message_type");
            if (type.ValueKind == JsonValueKind.Object)
            {
                if (type.TryGetProperty("ErrorResponse", out var error))
                {
                    var message = error.Deserialize(EngineJson.Default.ErrorBody)?.Message;
                    throw message is null
                        ? new EngineException("el motor devolvió un error sin texto")
                        : EngineException.Rejected(message);
                }

                if (type.TryGetProperty(expected, out var body))
                {
                    return body.Deserialize(typeInfo)
                        ?? throw new EngineException($"respuesta {expected} vacía");
                }
            }

            throw new EngineException($"respuesta inesperada del motor: se esperaba {expected}");
        }
        catch (Exception e) when (e is JsonException or KeyNotFoundException or InvalidOperationException)
        {
            throw new EngineException($"respuesta del motor no válida: {e.Message}", e);
        }
    }
}
