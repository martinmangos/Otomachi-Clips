using System.Diagnostics;
using OtomachiClips.Core;

namespace OtomachiClips.App.Shell;

internal static class Explorer
{
    public static void OpenFolder(string folder)
    {
        if (!Directory.Exists(folder))
        {
            throw new DirectoryNotFoundException($"No existe la carpeta {folder}");
        }

        using var process = Process.Start(new ProcessStartInfo(folder) { UseShellExecute = true });
    }

    /// <summary>Opens the folder with the file selected. Safe with any file name (no command line).</summary>
    public static void Reveal(string file)
    {
        var item = NativeMethods.ItemIdListFromPath(file);
        if (item == 0)
        {
            throw new FileNotFoundException("No se encontró el archivo del clip.", file);
        }

        try
        {
            var result = NativeMethods.SHOpenFolderAndSelectItems(item, 0, 0, 0);
            if (result < 0)
            {
                Log.Warn($"SHOpenFolderAndSelectItems 0x{result:X8}");
                throw new IOException("No se pudo abrir el Explorador.");
            }
        }
        finally
        {
            NativeMethods.ILFree(item);
        }
    }
}
