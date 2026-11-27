namespace OtomachiClips.Core.Library;

/// <summary>Reads the video codec of an MP4 from its sample entry box.</summary>
public static class CodecSniffer
{
    /// <summary>How much of the file end is searched: <c>moov</c> is written last.</summary>
    private const int TailBytes = 4 << 20;

    /// <summary><c>h264</c>, <c>hevc</c>, <c>av1</c> or null.</summary>
    public static string? Sniff(string path)
    {
        try
        {
            using var file = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            var length = (int)Math.Min(file.Length, TailBytes);
            var tail = new byte[length];
            file.Seek(-length, SeekOrigin.End);
            file.ReadExactly(tail);
            return FromTail(tail);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            return null;
        }
    }

    internal static string? FromTail(ReadOnlySpan<byte> tail)
    {
        if (tail.IndexOf("hvcC"u8) >= 0)
        {
            return "hevc";
        }

        if (tail.IndexOf("av1C"u8) >= 0)
        {
            return "av1";
        }

        return tail.IndexOf("avcC"u8) >= 0 ? "h264" : null;
    }
}
