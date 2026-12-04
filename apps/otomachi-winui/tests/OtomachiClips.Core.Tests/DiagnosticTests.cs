using System.IO.Compression;
using OtomachiClips.Core.Diagnostics;
using OtomachiClips.Core.Engine;
using OtomachiClips.Core.Platform;

namespace OtomachiClips.Core.Tests;

public class DiagnosticTests
{
    // Made-up private values: none of them may come out of a report.
    private static readonly PrivateValues Ana = new(
        @"C:\Users\Ana Prueba",
        "anaprueba",
        "PC-DE-ANA",
        [@"E:\Videos de Ana\Clips"],
        ["clave-secreta-123", "https://clips.ana.example", "clips.ana.example"]);

    private static string Clean(string line) => new Redactor(Ana).Line(line);

    [Theory]
    [InlineData("INFO capture source changed source=window:Chat con Marta - Navegador fps=60")]
    [InlineData("INFO pipeline started source=Window { name: \"Chat con Marta\" } fps=60")]
    [InlineData("WARN Device error: window not found: Chat con Marta")]
    [InlineData("WARN capture source not found: window:Chat con Marta")]
    [InlineData("capture_source_id = \"window:Chat con Marta\"")]
    public void Window_titles_are_hidden(string line)
    {
        var clean = Clean(line);

        Assert.DoesNotContain("Marta", clean);
        Assert.Contains("(título oculto)", clean);
    }

    [Theory]
    [InlineData("WARN otomachi_engine::service::replay_window: stream description changed from=(2560, 1440)")]
    [InlineData("INFO otomachi_capture_win::window:: ready")]
    [InlineData("INFO pipeline started source=Monitor { id: 1, name: \"\\\\\\\\.\\\\DISPLAY1\" } fps=60")]
    [InlineData("INFO capture source changed source=process:juego.exe")]
    [InlineData("INFO pipe otomachi-engine at \\\\.\\pipe\\otomachi-engine")]
    [InlineData("INFO adapter=Intel(R) UHD Graphics [8086:A788] driver 32.0.101.6790")]
    [InlineData(@"INFO loaded C:\Windows\System32\mfplat.dll and C:\Program Files (x86)\x\y.dll")]
    public void What_a_report_needs_stays(string line) => Assert.Equal(line, Clean(line));

    [Theory]
    [InlineData(@"saved path=C:\Users\Ana Prueba\Videos\OtomachiClips\1_replay.mp4",
        @"saved path=%USERPROFILE%\Videos\OtomachiClips\1_replay.mp4")]
    [InlineData("quoted \"C:\\\\Users\\\\Ana Prueba\\\\AppData\"", "quoted \"%USERPROFILE%\\\\AppData\"")]
    [InlineData("at c:/users/ana prueba/x", "at %USERPROFILE%/x")]
    [InlineData(@"at C:\Users\Otra Persona\x", @"at C:\Users\<usuario>\x")]
    [InlineData(@"saved path=E:\Videos de Ana\Clips\1.mp4", @"saved path=<carpeta de clips>\1.mp4")]
    [InlineData(@"cannot open D:\Cosas de Ana\foto.png", "cannot open <ruta oculta>")]
    [InlineData(@"cannot open \\nas-de-ana\fotos\a.mp4", "cannot open <ruta de red oculta>")]
    [InlineData("user anaprueba on PC-DE-ANA", "user <usuario> on <equipo>")]
    [InlineData("sent to ana@correo.example", "sent to <correo oculto>")]
    [InlineData("GET https://otro.example/v1?t=9 failed", "GET <dirección oculta> failed")]
    [InlineData("No such host is known. (clips.ana.example:443)", "No such host is known. (<oculto>:443)")]
    [InlineData("header X-Key: CLAVE-SECRETA-123", "header X-Key: <oculto>")]
    public void Paths_names_addresses_and_secrets_are_hidden(string line, string expected) =>
        Assert.Equal(expected, Clean(line));

    [Fact]
    public void Short_or_empty_values_do_not_erase_ordinary_text()
    {
        var redactor = new Redactor(new PrivateValues("", "al", "", [@"D:\"], ["", "ab"]));

        Assert.Equal("signal about a lab", redactor.Line("signal about a lab"));
    }

    [Fact]
    public void A_report_has_only_the_listed_files_and_nothing_private()
    {
        using var temp = new TempDir();
        var paths = new AppPaths("pipe", temp.File("clips/clips.db"), temp.File("config/config.toml",
            """
            # OtomachiClips engine configuration.
            target_fps = 60
            capture_source_id = "window:Chat con Marta"
            mic_enabled = true
            mic_device_id = "{0.0.1.00000000}.{microfono-de-ana}"
            output_dir = 'E:\Videos de Ana\Clips'
            a_setting_added_later = "algo privado"
            """));
        var apiHost = Core.Upload.MediaHostClient.ConfiguredOrigin.Host;
        temp.File("config/ui-prefs.txt", "upload_api_key=clave-secreta-123\n");
        temp.File("config/encoder-capabilities.json", "{\"app\":\"0.1.0\"}");
        temp.File("config/logs/engine.log",
            "INFO source=window:Chat con Marta\n" +
            @"INFO saved path=E:\Videos de Ana\Clips\1.mp4" + "\n");
        temp.File("config/logs/app.log.1", $"WARN subida: {apiHost} no responde (clave-secreta-123)\n");
        temp.File("config/logs/notas-privadas.txt", "algo privado");
        temp.File("config/logs/engine.log.99", "algo privado");
        var destination = Path.Combine(temp.Path, "informe.zip");
        var status = new EngineStatus { State = "Ready", LastError = "window not found: Chat con Marta" };
        var facts = new DiagnosticFacts("1.2.3", status,
        [
            new CaptureSource("monitor:1", "Pantalla 1", "Monitor", [2560, 1440], Primary: true),
            new CaptureSource("window:7", "Chat con Marta", "Window", null),
        ]);
        var values = DiagnosticBundle.PrivateValuesOfThisPc(paths, @"E:\Videos de Ana\Clips");

        DiagnosticBundle.Write(destination, paths, @"E:\Videos de Ana\Clips", facts, new Redactor(values));

        using var zip = ZipFile.OpenRead(destination);
        Assert.Equal(
            ["LEEME.txt", "ajustes.txt", "codificadores.json", "equipo.txt", "registros/app.log.1", "registros/engine.log"],
            zip.Entries.Select(e => e.FullName).Order(StringComparer.Ordinal));
        var all = string.Join('\n', zip.Entries.Select(Read));
        foreach (var secret in new[]
        {
            "Marta", "Videos de Ana", "clave-secreta-123", apiHost, "microfono-de-ana",
            "algo privado",
        })
        {
            Assert.DoesNotContain(secret, all, StringComparison.OrdinalIgnoreCase);
        }

        Assert.Contains("target_fps = 60", all);
        Assert.Contains("micrófono elegido = sí", all);
        Assert.Contains("subida configurada = sí", all);
        Assert.Contains("Pantalla: 2560×1440, externa, principal", all);
        Assert.Contains("<carpeta de clips>", all);
        Assert.False(File.Exists(destination + ".part"));
    }

    [Fact]
    public void A_report_can_be_made_with_nothing_but_this_pc()
    {
        using var temp = new TempDir();
        var paths = new AppPaths("pipe", Path.Combine(temp.Path, "clips.db"), Path.Combine(temp.Path, "no", "config.toml"));
        var destination = temp.File("informe.zip", "an older report");

        DiagnosticBundle.Write(destination, paths, temp.Path, new DiagnosticFacts("1.0.0", null, []), new Redactor(Ana));

        using var zip = ZipFile.OpenRead(destination);
        Assert.Equal(
            ["LEEME.txt", "ajustes.txt", "equipo.txt"],
            zip.Entries.Select(e => e.FullName).Order(StringComparer.Ordinal));
        Assert.Contains("no respondía", Read(zip.GetEntry("equipo.txt")!));
    }

    [Fact]
    public void The_app_log_keeps_the_runs_before()
    {
        using var temp = new TempDir();
        var path = Path.Combine(temp.Path, "app.log");
        for (var run = 1; run <= Log.Kept + 2; run++)
        {
            Log.SetAside(path);
            temp.File("app.log", $"run {run}");
        }

        Assert.Equal($"run {Log.Kept + 2}", File.ReadAllText(path));
        Assert.Equal($"run {Log.Kept + 1}", File.ReadAllText(path + ".1"));
        Assert.Equal("run 3", File.ReadAllText($"{path}.{Log.Kept - 1}"));
        Assert.Equal(Log.Kept, Directory.GetFiles(temp.Path).Length);
    }

    private static string Read(ZipArchiveEntry entry)
    {
        using var reader = new StreamReader(entry.Open());
        return reader.ReadToEnd();
    }
}
