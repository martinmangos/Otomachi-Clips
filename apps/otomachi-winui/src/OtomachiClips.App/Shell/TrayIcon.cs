using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using OtomachiClips.Core;

namespace OtomachiClips.App.Shell;

internal sealed record TrayItem(string Text, bool Enabled, Action? Invoke)
{
    public static readonly TrayItem Separator = new("", false, null);
}

/// <summary>
/// Notification area icon with a native menu. Its hidden window is pumped by the UI thread's message
/// loop, so every callback runs on the UI thread.
/// </summary>
internal sealed unsafe class TrayIcon : IDisposable
{
    private const uint CallbackMessage = 0x8001; // WM_APP + 1
    private const uint WmContextMenu = 0x007B;
    private const uint NinSelect = 0x0400;
    private const uint NinKeySelect = 0x0401;
    private const uint NimAdd = 0;
    private const uint NimDelete = 2;
    private const uint NimSetVersion = 4;
    private const string ClassName = "OtomachiClips.Tray";

    private static TrayIcon? _current;

    private readonly Func<IReadOnlyList<TrayItem>> _menu;
    private readonly Action _activate;
    private readonly uint _taskbarCreated;
    private readonly nint _window;
    private readonly nint _icon;
    private bool _disposed;

    public TrayIcon(string iconPath, Func<IReadOnlyList<TrayItem>> menu, Action activate)
    {
        _menu = menu;
        _activate = activate;
        _current = this;

        var instance = NativeMethods.GetModuleHandle(null);
        fixed (char* className = ClassName)
        {
            var windowClass = new NativeMethods.WindowClass
            {
                Size = (uint)sizeof(NativeMethods.WindowClass),
                WindowProc = &WindowProc,
                Instance = instance,
                ClassName = className,
            };
            NativeMethods.RegisterClassEx(&windowClass);
        }

        // A hidden top-level window: message-only windows do not get "TaskbarCreated".
        _window = NativeMethods.CreateWindowEx(0, ClassName, ClassName, 0, 0, 0, 0, 0, 0, 0, instance, 0);
        _taskbarCreated = NativeMethods.RegisterWindowMessage("TaskbarCreated");

        const uint imageIcon = 1;
        const uint loadFromFile = 0x10;
        const int smallIconWidth = 49;
        const int smallIconHeight = 50;
        _icon = NativeMethods.LoadImage(
            0, iconPath, imageIcon,
            NativeMethods.GetSystemMetrics(smallIconWidth), NativeMethods.GetSystemMetrics(smallIconHeight),
            loadFromFile);
        Add();
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }

        _disposed = true;
        var data = Data();
        NativeMethods.ShellNotifyIcon(NimDelete, &data);
        NativeMethods.DestroyWindow(_window);
        if (_icon != 0)
        {
            NativeMethods.DestroyIcon(_icon);
        }

        _current = null;
    }

    private NativeMethods.NotifyIconData Data() => new()
    {
        Size = (uint)sizeof(NativeMethods.NotifyIconData),
        Window = _window,
        Id = 1,
    };

    private void Add()
    {
        const uint message = 0x01;
        const uint icon = 0x02;
        const uint tip = 0x04;
        const uint showTip = 0x80;
        var data = Data();
        data.Flags = message | icon | tip | showTip;
        data.CallbackMessage = CallbackMessage;
        data.Icon = _icon;
        "OtomachiClips".AsSpan().CopyTo(new Span<char>(data.Tip, 127));
        if (!NativeMethods.ShellNotifyIcon(NimAdd, &data))
        {
            Log.Warn("no se pudo crear el icono de la bandeja");
            return;
        }

        data.Version = 4;
        NativeMethods.ShellNotifyIcon(NimSetVersion, &data);
    }

    private void ShowMenu()
    {
        const uint menuString = 0x0000;
        const uint menuGrayed = 0x0001;
        const uint menuSeparator = 0x0800;
        const uint rightButton = 0x0002;
        const uint returnCommand = 0x0100;

        var items = _menu();
        var menu = NativeMethods.CreatePopupMenu();
        try
        {
            for (var i = 0; i < items.Count; i++)
            {
                var flags = items[i] == TrayItem.Separator ? menuSeparator : menuString | (items[i].Enabled ? 0 : menuGrayed);
                NativeMethods.AppendMenu(menu, flags, (nuint)(i + 1), items[i].Text);
            }

            NativeMethods.Point cursor;
            NativeMethods.GetCursorPos(&cursor);
            NativeMethods.SetForegroundWindow(_window); // otherwise the menu does not close on outside clicks
            var chosen = (int)NativeMethods.TrackPopupMenu(menu, rightButton | returnCommand, cursor.X, cursor.Y, 0, _window, 0);
            if (chosen > 0 && chosen <= items.Count)
            {
                items[chosen - 1].Invoke?.Invoke();
            }
        }
        finally
        {
            NativeMethods.DestroyMenu(menu);
        }
    }

    [UnmanagedCallersOnly]
    private static nint WindowProc(nint window, uint message, nuint wParam, nint lParam)
    {
        try
        {
            if (_current is { } tray)
            {
                if (message == CallbackMessage)
                {
                    switch ((uint)(lParam & 0xFFFF))
                    {
                        case NinSelect or NinKeySelect:
                            tray._activate();
                            break;
                        case WmContextMenu:
                            tray.ShowMenu();
                            break;
                    }

                    return 0;
                }

                if (message == tray._taskbarCreated && !tray._disposed)
                {
                    tray.Add(); // Explorer restarted
                }
            }
        }
        catch (Exception e)
        {
            // An exception must never cross into native code.
            Log.Error("error en la bandeja", e);
        }

        return NativeMethods.DefWindowProc(window, message, wParam, lParam);
    }
}
