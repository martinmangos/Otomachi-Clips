using System.Buffers.Binary;
using System.Runtime.InteropServices;

namespace OtomachiClips.Core.Sounds;

/// <summary>
/// Voices played on save (ADR-024): WAV files in <c>sounds\</c> next to the app, scaled by the volume
/// in memory. A missing file means silence, never a Windows system sound.
/// </summary>
public sealed partial class VoiceSounds(string directory)
{
    private const int OkCount = 6;
    private const string NoSpacePrefix = "No hay espacio en disco";

    private readonly Lock _gate = new();
    private int _lastOk = -1;
    private nint _playing;

    /// <summary>False when there is no voice file to play.</summary>
    public bool PlayResult(bool ok, string detail, int volume)
    {
        var index = 0;
        if (ok)
        {
            index = Pick(_lastOk, OkCount, Random.Shared.Next());
            _lastOk = index;
        }

        return Play(FileName(ok, detail, index), volume);
    }

    /// <summary>An index in <c>0..count</c> that never equals <paramref name="last"/>.</summary>
    internal static int Pick(int last, int count, int seed)
    {
        if (last < 0 || last >= count)
        {
            return seed % count;
        }

        var index = seed % (count - 1);
        return index >= last ? index + 1 : index;
    }

    internal static string FileName(bool ok, string detail, int index)
    {
        if (ok)
        {
            return $"ok_{index + 1}.wav";
        }

        return detail.StartsWith(NoSpacePrefix, StringComparison.Ordinal) ? "no_space.wav" : "error.wav";
    }

    /// <summary>
    /// Scales PCM16, PCM24 or float32 samples to <paramref name="volume"/> percent, keeping the header.
    /// Null when the bytes are not a WAV in one of those formats.
    /// </summary>
    internal static byte[]? Scale(ReadOnlySpan<byte> wav, int volume)
    {
        if (wav.Length < 12 || !wav[..4].SequenceEqual("RIFF"u8) || !wav[8..12].SequenceEqual("WAVE"u8))
        {
            return null;
        }

        var layout = FindSamples(wav);
        if (layout.DataStart < 0)
        {
            return null;
        }

        var gain = Math.Clamp(volume, 0, 100) / 100f;
        var output = wav.ToArray();
        var samples = output.AsSpan(layout.DataStart, layout.DataLength);
        switch (layout.Format, layout.Bits)
        {
            case (1, 16):
                ScalePcm16(samples, gain);
                break;
            case (1, 24):
                ScalePcm24(samples, gain);
                break;
            case (3, 32):
                ScaleFloat32(samples, gain);
                break;
            default:
                return null;
        }

        return output;
    }

    private readonly record struct Samples(int Format, int Bits, int DataStart, int DataLength);

    /// <summary>The format from the <c>fmt </c> chunk and where the <c>data</c> chunk is.</summary>
    private static Samples FindSamples(ReadOnlySpan<byte> wav)
    {
        var found = new Samples(0, 0, -1, 0);
        long position = 12;
        while (position + 8 <= wav.Length)
        {
            var at = (int)position;
            var size = BinaryPrimitives.ReadUInt32LittleEndian(wav[(at + 4)..]);
            var body = at + 8;
            var end = (int)Math.Min(body + (long)size, wav.Length);
            if (wav.Slice(at, 4).SequenceEqual("fmt "u8) && end - body >= 16)
            {
                found = found with
                {
                    Format = BinaryPrimitives.ReadUInt16LittleEndian(wav[body..]),
                    Bits = BinaryPrimitives.ReadUInt16LittleEndian(wav[(body + 14)..]),
                };
            }
            else if (wav.Slice(at, 4).SequenceEqual("data"u8))
            {
                found = found with { DataStart = body, DataLength = end - body };
            }

            position = end + (size & 1);
        }

        return found;
    }

    private static void ScalePcm16(Span<byte> samples, float gain)
    {
        for (var i = 0; i + 2 <= samples.Length; i += 2)
        {
            var value = BinaryPrimitives.ReadInt16LittleEndian(samples[i..]);
            BinaryPrimitives.WriteInt16LittleEndian(samples[i..], (short)MathF.Round(value * gain, MidpointRounding.AwayFromZero));
        }
    }

    private static void ScalePcm24(Span<byte> samples, float gain)
    {
        for (var i = 0; i + 3 <= samples.Length; i += 3)
        {
            var value = ((samples[i] << 8) | (samples[i + 1] << 16) | (samples[i + 2] << 24)) >> 8;
            var scaled = (int)MathF.Round(value * gain, MidpointRounding.AwayFromZero);
            (samples[i], samples[i + 1], samples[i + 2]) = ((byte)scaled, (byte)(scaled >> 8), (byte)(scaled >> 16));
        }
    }

    private static void ScaleFloat32(Span<byte> samples, float gain)
    {
        for (var i = 0; i + 4 <= samples.Length; i += 4)
        {
            BinaryPrimitives.WriteSingleLittleEndian(samples[i..], BinaryPrimitives.ReadSingleLittleEndian(samples[i..]) * gain);
        }
    }

    internal bool Play(string fileName, int volume)
    {
        byte[] bytes;
        try
        {
            bytes = File.ReadAllBytes(Path.Combine(directory, fileName));
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            return false;
        }

        if (Scale(bytes, volume) is not { } wav)
        {
            return false;
        }

        const uint Async = 0x0001;
        const uint NoDefault = 0x0002;
        const uint Memory = 0x0004;
        lock (_gate)
        {
            // SND_MEMORY reads the buffer while playing: stop the previous voice before freeing it.
            _ = PlaySound(0, 0, 0);
            if (_playing != 0)
            {
                Marshal.FreeHGlobal(_playing);
            }

            _playing = Marshal.AllocHGlobal(wav.Length);
            Marshal.Copy(wav, 0, _playing, wav.Length);
            return PlaySound(_playing, 0, Async | NoDefault | Memory);
        }
    }

    [LibraryImport("winmm.dll", EntryPoint = "PlaySoundW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool PlaySound(nint sound, nint module, uint flags);
}
