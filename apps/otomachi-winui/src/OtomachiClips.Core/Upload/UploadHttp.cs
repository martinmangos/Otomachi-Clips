using System.Net;
using System.Text.Json;
using System.Text.Json.Serialization.Metadata;

namespace OtomachiClips.Core.Upload;

internal sealed class UploadHttp(HttpClient client, string key)
{
    internal static readonly TimeSpan RequestTimeout = TimeSpan.FromSeconds(15);

    public HttpRequestMessage Request(HttpMethod method, string path)
    {
        // With HTTP/1.1, concurrent requests use separate connections through the tunnel.
        var request = new HttpRequestMessage(method, path)
        {
            Version = HttpVersion.Version11,
            VersionPolicy = HttpVersionPolicy.RequestVersionExact,
        };
        request.Headers.TryAddWithoutValidation("X-API-Key", key);
        return request;
    }

    public async Task<T> ReadAsync<T>(HttpRequestMessage request, JsonTypeInfo<T> typeInfo, CancellationToken cancel)
    {
        var body = await SendAsync(request, cancel).ConfigureAwait(false);
        try
        {
            return JsonSerializer.Deserialize(body, typeInfo)
                ?? throw new UploadException("Respuesta vacía del servidor");
        }
        catch (JsonException e)
        {
            throw new UploadException($"Respuesta del servidor no válida: {e.Message}", e);
        }
    }

    public async Task<string> SendAsync(HttpRequestMessage request, CancellationToken cancel)
    {
        try
        {
            using var response = await client.SendAsync(request, cancel).ConfigureAwait(false);
            var body = await response.Content.ReadAsStringAsync(cancel).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode)
            {
                throw new UploadException(ApiError(response.StatusCode, body))
                {
                    StatusCode = response.StatusCode,
                    IsTransient = (int)response.StatusCode is >= 500 and < 600,
                };
            }

            return body;
        }
        catch (Exception e) when (e is HttpRequestException or IOException)
        {
            throw new UploadException($"Fallo de red al subir: {e.Message}", e) { IsTransient = true };
        }
        catch (OperationCanceledException e) when (!cancel.IsCancellationRequested)
        {
            throw new UploadException("Se agotó el tiempo de espera de la conexión.", e) { IsTransient = true };
        }
    }

    private static string ApiError(HttpStatusCode status, string body)
    {
        try
        {
            using var document = JsonDocument.Parse(body);
            foreach (var name in (string[])["error", "message"])
            {
                if (document.RootElement.ValueKind == JsonValueKind.Object
                    && document.RootElement.TryGetProperty(name, out var value)
                    && value.ValueKind == JsonValueKind.String)
                {
                    return value.GetString()!;
                }
            }
        }
        catch (JsonException)
        {
            // Not JSON: fall back to the status.
        }

        return status switch
        {
            HttpStatusCode.RequestEntityTooLarge => "El archivo supera el tamaño máximo del servidor",
            HttpStatusCode.TooManyRequests => "Demasiadas subidas, espera un momento",
            _ => $"Respuesta inesperada del servidor (HTTP {(int)status})",
        };
    }
}
