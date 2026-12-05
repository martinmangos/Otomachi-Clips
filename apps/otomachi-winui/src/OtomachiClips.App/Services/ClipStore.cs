using System.Collections.ObjectModel;
using OtomachiClips.App.ViewModels;
using OtomachiClips.Core;
using OtomachiClips.Core.Library;
using OtomachiClips.Core.Platform;
using OtomachiClips.Core.Upload;

namespace OtomachiClips.App.Services;

/// <summary>The clips shared by every page. Works with the engine stopped.</summary>
public sealed class ClipStore(AppPaths paths, EngineMonitor monitor)
{
    private Task? _refreshTask;
    private bool _refreshRequested;

    /// <summary>Newest first.</summary>
    public ObservableCollection<ClipItem> Clips { get; } = [];

    public string? Error { get; private set; }

    public event Action? Changed;

    /// <summary>The configured output folder is allowed too, once the engine has reported it.</summary>
    public ClipLibrary Open() => new(paths.DatabasePath, monitor.Config?.OutputPath);

    public ClipItem? Find(string id) => Clips.FirstOrDefault(c => c.Record.Id == id);

    public Task RefreshAsync()
    {
        _refreshRequested = true;
        return _refreshTask ??= RefreshPendingAsync();
    }

    private async Task RefreshPendingAsync()
    {
        // Publish the shared task before starting SQLite work on the UI thread.
        await Task.Yield();
        try
        {
            while (_refreshRequested)
            {
                _refreshRequested = false;
                await RefreshOnceAsync();
            }
        }
        finally
        {
            _refreshTask = null;
        }
    }

    private async Task RefreshOnceAsync()
    {
        try
        {
            var library = Open();
            var records = await library.ListAsync();
            var rows = await Task.Run(() => records.Select(record =>
            {
                var file = library.ResolveFile(record);
                return (Record: record, File: file, Url: file is null ? null : UploadInfo.Read(file)?.Url);
            }).ToList());

            Error = null;
            Merge(rows);
        }
        catch (Exception e) when (e is ClipLibraryException or IOException or UnauthorizedAccessException)
        {
            Log.Warn($"biblioteca: {e.Message}");
            Error = e.Message;
        }

        Changed?.Invoke();
    }

    public async Task<RemovedClipFiles> DeleteAsync(ClipItem clip)
    {
        var library = Open();
        var report = await library.DeleteAsync(clip.Record.Id);
        if (clip.File is not null)
        {
            UploadInfo.Remove(clip.File); // the remote file stays; only the local record goes
        }

        await RefreshAsync();
        return report;
    }

    // Keeps existing items so scroll position and running uploads survive a refresh.
    private void Merge(List<(ClipRecord Record, string? File, string? Url)> rows)
    {
        var existing = Clips.ToDictionary(c => c.Record.Id);
        var target = rows.Select(row =>
        {
            if (existing.TryGetValue(row.Record.Id, out var item) && item.Record == row.Record && item.File == row.File)
            {
                item.UploadUrl = row.Url;
                return item;
            }

            return new ClipItem(row.Record, row.File, row.Url);
        }).ToList();

        for (var i = Clips.Count - 1; i >= 0; i--)
        {
            if (!target.Contains(Clips[i]))
            {
                Clips.RemoveAt(i);
            }
        }

        for (var i = 0; i < target.Count; i++)
        {
            var at = Clips.IndexOf(target[i]);
            if (at < 0)
            {
                Clips.Insert(i, target[i]);
            }
            else if (at != i)
            {
                Clips.Move(at, i);
            }
        }
    }
}
