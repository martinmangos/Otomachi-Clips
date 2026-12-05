using System.Diagnostics.CodeAnalysis;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using OtomachiClips.App.Controls;
using OtomachiClips.App.Services;
using OtomachiClips.App.Shell;
using OtomachiClips.Core;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Platform;

namespace OtomachiClips.App;

[SuppressMessage("Design", "CA1001:Types that own disposable fields should be disposable",
    Justification = "The app lives as long as the process; the tray icon is disposed on exit.")]
public partial class App : Application
{
    private TrayIcon? _tray;
    private SingleInstance? _instance;

    internal App(SingleInstance instance, bool startInBackground)
    {
        _instance = instance;
        StartInBackground = startInBackground;
        UnhandledException += (_, e) =>
        {
            Log.Error($"excepción XAML no controlada: {e.Message}", e.Exception);
            // A failed click must not take down the tray, the notices and auto upload with it.
            e.Handled = true;
        };
        AppDomain.CurrentDomain.UnhandledException += (_, e) => Log.Error("excepción no controlada", e.ExceptionObject as Exception);
        InitializeComponent();
    }

    private bool StartInBackground { get; }

    public static AppServices Services { get; private set; } = null!;

    private static MainWindow? _window;

    public static MainWindow Window => _window ??= new MainWindow();

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        var dispatcher = DispatcherQueue.GetForCurrentThread();
        Services = new AppServices(dispatcher);

        _tray = new TrayIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "AppIcon.ico"), TrayMenu, ShowMainWindow);
        _instance?.OnSecondLaunch(() => dispatcher.TryEnqueue(ShowMainWindow));

        Services.Monitor.WindowVisible = !StartInBackground;
        Services.Start();
        if (!StartInBackground)
        {
            ShowMainWindow();
        }
    }

    private static void ShowMainWindow() => Window.ShowAndActivate();

    private static void ShowClips()
    {
        var window = Window;
        window.Navigate("library");
        window.ShowAndActivate();
    }

    /// <summary>Stops the engine, removes the tray icon and hands over to the updater.</summary>
    public async Task UpdateAndRestartAsync()
    {
        try
        {
            // A clean stop; the updater would otherwise kill the engine to replace its exe.
            await Services.ShutdownEngineAsync();
        }
        catch (EngineException e)
        {
            Log.Warn($"actualizar, detener motor: {e.Message}");
        }

        _tray?.Dispose();
        _tray = null;
        _instance?.Dispose();
        _instance = null;
        Services.Updates.ApplyAndRestart();
    }

    /// <summary>Ends the app; the engine keeps running unless it was shut down first.</summary>
    public void Quit()
    {
        _tray?.Dispose();
        _tray = null;
        Services.Dispose();
        _instance?.Dispose();
        _instance = null;
        Exit();
    }

    private IReadOnlyList<TrayItem> TrayMenu()
    {
        var status = Services.Monitor.Status;
        var online = status is not null;
        var recording = status?.IsRecording ?? false;
        return (TrayItem[])
        [
            new("Abrir OtomachiClips", true, ShowMainWindow),
            new("Abrir clips", true, ShowClips),
            new("Guardar clip", recording, () => RunTray("guardar", () => Services.SaveReplayAsync("tray"))),
            new(recording ? "Pausar Instant Replay" : "Activar Instant Replay", online, () => RunTray("replay", () => Services.SetReplayAsync(!recording))),
            new("Elegir qué grabar…", online, ChooseSourceFromTray),
            TrayItem.Separator,
            new("Cerrar (seguir grabando)", true, Quit),
            new("Dejar de grabar y cerrar", online, () => RunTray("detener motor", async () =>
            {
                try
                {
                    await Services.ShutdownEngineAsync();
                }
                finally
                {
                    Quit();
                }
            })),
        ];
    }

    private void ChooseSourceFromTray()
    {
        Window.ShowAndActivate();
        RunTray("elegir qué grabar", () => SourcePickerDialog.ChooseAsync(Window.DialogRoot));
    }

    // The engine reports save failures in its status, which raises the notice; here only log.
    private static async void RunTray(string action, Func<Task> work)
    {
        try
        {
            await work();
        }
        catch (EngineException e)
        {
            Log.Warn($"bandeja, {action}: {e.Message}");
        }
        catch (Exception e)
        {
            Log.Error($"bandeja, {action}", e);
        }
    }
}
