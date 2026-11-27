using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace OtomachiClips.Core.Library;

/// <summary>Outcome of removing the files of a clip from disk.</summary>
public sealed record RemovedClipFiles(List<string> Removed, List<string> SkippedOutside);

/// <summary>
/// The safety rules for clip files, ported from otomachi-storage: files are only read or deleted when
/// they resolve (links, junctions and <c>..</c> included) inside an allowed clip folder.
/// </summary>
public static partial class ClipPaths
{
    /// <summary>The only extensions that are ever removed.</summary>
    private static readonly string[] ClipExtensions = ["mp4", "clip", "h264", "jpg"];

    /// <summary>
    /// Resolved path of <paramref name="filePath"/> (relative paths start at the first folder),
    /// or null when it does not exist or lies outside every allowed folder.
    /// </summary>
    public static string? Resolve(IReadOnlyList<string> allowedDirs, string filePath)
    {
        if (allowedDirs.Count == 0 || FinalPath(allowedDirs[0]) is not { } primary)
        {
            return null;
        }

        var resolved = FinalPath(Path.Combine(primary, filePath));
        return resolved is not null && IsInside(CanonicalRoots(allowedDirs), resolved) ? resolved : null;
    }

    /// <summary>
    /// Deletes the clip's file and its siblings with a clip extension. Throws if the primary folder
    /// cannot be resolved or a file cannot be removed, so the caller keeps the database row.
    /// </summary>
    public static RemovedClipFiles Remove(IReadOnlyList<string> allowedDirs, string filePath)
    {
        if (allowedDirs.Count == 0 || FinalPath(allowedDirs[0]) is null)
        {
            throw new IOException("No se pudo resolver la carpeta de clips.");
        }

        var roots = CanonicalRoots(allowedDirs);
        var report = new RemovedClipFiles([], []);
        foreach (var candidate in Candidates(Path.Combine(allowedDirs[0], filePath)))
        {
            if (!File.Exists(candidate) || FinalPath(candidate) is not { } resolved)
            {
                continue;
            }

            if (!IsInside(roots, resolved))
            {
                report.SkippedOutside.Add(candidate);
                continue;
            }

            // Deletes the entry itself: for a link, the target is not touched.
            File.Delete(candidate);
            report.Removed.Add(candidate);
        }

        return report;
    }

    /// <summary>Empty without a clip extension, so unrelated files (and the database) are never candidates.</summary>
    internal static IReadOnlyList<string> Candidates(string filePath)
    {
        var extension = Path.GetExtension(filePath).TrimStart('.');
        if (!ClipExtensions.Contains(extension, StringComparer.OrdinalIgnoreCase))
        {
            return [];
        }

        var candidates = new List<string> { filePath };
        foreach (var sibling in ClipExtensions.Select(e => Path.ChangeExtension(filePath, e)))
        {
            if (!candidates.Contains(sibling, StringComparer.OrdinalIgnoreCase))
            {
                candidates.Add(sibling);
            }
        }

        return candidates;
    }

    private static List<string> CanonicalRoots(IReadOnlyList<string> dirs) =>
        dirs.Where(Path.IsPathFullyQualified).Select(FinalPath).OfType<string>().ToList();

    private static bool IsInside(List<string> roots, string path) =>
        roots.Any(root => path.StartsWith(Path.TrimEndingDirectorySeparator(root) + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase));

    /// <summary>The path Windows really opens, with every link resolved. Null if it does not exist.</summary>
    internal static unsafe string? FinalPath(string path)
    {
        const uint ShareAll = 0x7;
        const uint OpenExisting = 3;
        const uint BackupSemantics = 0x02000000; // required to open directories

        using var handle = CreateFile(path, 0, ShareAll, 0, OpenExisting, BackupSemantics, 0);
        if (handle.IsInvalid)
        {
            return null;
        }

        var buffer = new char[32768];
        fixed (char* pointer = buffer)
        {
            var length = GetFinalPathNameByHandle(handle, pointer, (uint)buffer.Length, 0);
            if (length == 0 || length >= buffer.Length)
            {
                return null;
            }

            var result = new string(buffer, 0, (int)length);
            if (result.StartsWith(@"\\?\UNC\", StringComparison.Ordinal))
            {
                return @"\\" + result[8..];
            }

            return result.StartsWith(@"\\?\", StringComparison.Ordinal) ? result[4..] : result;
        }
    }

    [LibraryImport("kernel32.dll", EntryPoint = "CreateFileW", SetLastError = true, StringMarshalling = StringMarshalling.Utf16)]
    private static partial SafeFileHandle CreateFile(string name, uint access, uint share, nint security, uint disposition, uint flags, nint template);

    [LibraryImport("kernel32.dll", EntryPoint = "GetFinalPathNameByHandleW", SetLastError = true)]
    private static unsafe partial uint GetFinalPathNameByHandle(SafeFileHandle file, char* path, uint length, uint flags);
}
