using Microsoft.Data.Sqlite;

namespace OtomachiClips.Core.Library;

/// <summary>A row of <c>clips.db</c>. Timestamps are nanoseconds.</summary>
public sealed record ClipRecord(
    string Id,
    long StartTimestamp,
    long EndTimestamp,
    string FilePath,
    string Resolution,
    int Fps,
    int BitrateKbps,
    long CreatedAt);

public sealed class ClipLibraryException(string message, Exception? inner = null) : Exception(message, inner);

/// <summary>
/// The clip library, readable with the engine stopped. The engine owns the schema: this class never
/// creates or migrates it, and rejects a newer one.
/// </summary>
public sealed class ClipLibrary
{
    private const long SupportedSchema = 1;
    private const string Columns =
        "id, start_timestamp, end_timestamp, file_path, resolution, fps, bitrate_kbps, created_at";

    private readonly string _databasePath;
    private readonly List<string> _dirs;

    /// <param name="databasePath">The engine's <c>clips.db</c>; its folder is the primary clip folder.</param>
    /// <param name="outputDir">The configured output folder, if known. Ignored unless absolute.</param>
    public ClipLibrary(string databasePath, string? outputDir = null)
    {
        _databasePath = Path.GetFullPath(databasePath);
        _dirs = [Path.GetDirectoryName(_databasePath)!];
        if (!string.IsNullOrEmpty(outputDir) && Path.IsPathFullyQualified(outputDir))
        {
            _dirs.Add(outputDir);
        }
    }

    /// <summary>Folders where clip files may be read and deleted.</summary>
    public IReadOnlyList<string> AllowedDirs => _dirs;

    /// <summary>Newest first. Empty (and nothing is created) when there is no database yet.</summary>
    public Task<IReadOnlyList<ClipRecord>> ListAsync() => Task.Run<IReadOnlyList<ClipRecord>>(() =>
    {
        if (!File.Exists(_databasePath))
        {
            return [];
        }

        return Run(connection =>
        {
            using var command = connection.CreateCommand();
            command.CommandText = $"SELECT {Columns} FROM clips ORDER BY created_at DESC";
            using var reader = command.ExecuteReader();
            var clips = new List<ClipRecord>();
            while (reader.Read())
            {
                clips.Add(new ClipRecord(
                    reader.GetString(0),
                    reader.GetInt64(1),
                    reader.GetInt64(2),
                    reader.GetString(3),
                    reader.GetString(4),
                    reader.GetInt32(5),
                    reader.GetInt32(6),
                    reader.GetInt64(7)));
            }

            return clips;
        });
    });

    /// <summary>The clip's file on disk, only when it is inside an allowed folder.</summary>
    public string? ResolveFile(ClipRecord clip) => ClipPaths.Resolve(_dirs, clip.FilePath);

    /// <summary>
    /// Removes the clip's files, then its row. If a file exists but cannot be removed the row stays,
    /// so the operation can be retried.
    /// </summary>
    public Task<RemovedClipFiles> DeleteAsync(string id) => Task.Run(() => Run(connection =>
    {
        using var query = connection.CreateCommand();
        query.CommandText = "SELECT file_path FROM clips WHERE id = $id";
        query.Parameters.AddWithValue("$id", id);
        if (query.ExecuteScalar() is not string filePath)
        {
            throw new ClipLibraryException($"No se encontró el clip {id}.");
        }

        var report = ClipPaths.Remove(_dirs, filePath);

        using var delete = connection.CreateCommand();
        delete.CommandText = "DELETE FROM clips WHERE id = $id";
        delete.Parameters.AddWithValue("$id", id);
        delete.ExecuteNonQuery();
        return report;
    }));

    private T Run<T>(Func<SqliteConnection, T> work)
    {
        try
        {
            var options = new SqliteConnectionStringBuilder
            {
                DataSource = _databasePath,
                Mode = SqliteOpenMode.ReadWrite, // never creates the file
                Pooling = false, // do not keep the engine's file open
                DefaultTimeout = 5, // same busy wait as the engine
            };
            using var connection = new SqliteConnection(options.ConnectionString);
            connection.Open();
            using (var version = connection.CreateCommand())
            {
                version.CommandText = "PRAGMA user_version";
                var current = (long)version.ExecuteScalar()!;
                if (current > SupportedSchema)
                {
                    throw new ClipLibraryException(
                        $"La biblioteca usa el esquema {current}, más nuevo que el que admite esta versión ({SupportedSchema}). Actualiza OtomachiClips.");
                }
            }

            return work(connection);
        }
        catch (SqliteException e)
        {
            throw new ClipLibraryException($"No se pudo leer la biblioteca: {e.Message}", e);
        }
    }
}
