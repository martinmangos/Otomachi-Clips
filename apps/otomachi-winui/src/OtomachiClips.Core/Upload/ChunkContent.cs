using System.Buffers;
using System.Net;
using System.Net.Http.Headers;
using Microsoft.Win32.SafeHandles;

namespace OtomachiClips.Core.Upload;

/// <summary>Streams a fixed range of a clip using positional reads shared by concurrent requests.</summary>
internal sealed class ChunkContent : HttpContent
{
    private const int BufferSize = 256 * 1024;
    private readonly SafeFileHandle _file;
    private readonly long _offset;
    private readonly long _length;
    private readonly Action<long> _report;

    public ChunkContent(SafeFileHandle file, long offset, long length, Action<long> report)
    {
        _file = file;
        _offset = offset;
        _length = length;
        _report = report;
        Headers.ContentType = new MediaTypeHeaderValue("application/octet-stream");
    }

    protected override Task SerializeToStreamAsync(Stream stream, TransportContext? context) =>
        SerializeToStreamAsync(stream, context, CancellationToken.None);

    protected override async Task SerializeToStreamAsync(
        Stream stream, TransportContext? context, CancellationToken cancellationToken)
    {
        var capacity = (int)Math.Min(BufferSize, _length);
        var buffer = ArrayPool<byte>.Shared.Rent(capacity);
        try
        {
            long sent = 0;
            while (sent < _length)
            {
                var count = (int)Math.Min(capacity, _length - sent);
                var read = await ReadAsync(buffer.AsMemory(0, count), sent, cancellationToken).ConfigureAwait(false);
                await stream.WriteAsync(buffer.AsMemory(0, read), cancellationToken).ConfigureAwait(false);
                sent += read;
                _report(sent);
            }
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(buffer, clearArray: true);
        }
    }

    private async ValueTask<int> ReadAsync(Memory<byte> buffer, long sent, CancellationToken cancel)
    {
        try
        {
            var read = await RandomAccess.ReadAsync(_file, buffer, _offset + sent, cancel).ConfigureAwait(false);
            return read > 0 ? read : throw new UploadException("El archivo del clip está incompleto.");
        }
        catch (IOException e)
        {
            throw new UploadException($"No se pudo leer el clip: {e.Message}", e);
        }
    }

    protected override bool TryComputeLength(out long length)
    {
        length = _length;
        return true;
    }
}
