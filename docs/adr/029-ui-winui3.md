# ADR-029: UI de escritorio = WinUI 3 (C#, .NET 10, Native AOT)

- **Fecha:** 2026-11-26
- **Estado:** Aceptado. Desde el 2026-11-27 es el único dashboard del repositorio. La app aún no es pública.

## Contexto

El motor es un proceso aparte y habla por Named Pipe, así que la interfaz se puede elegir sin tocarlo.
Queremos el estilo nativo real de Windows y el menor consumo posible mientras se juega.

## Decisión

| Tema | Decisión |
|------|----------|
| Lenguaje y runtime | C# sobre .NET 10 (LTS), SDK 10.0.404 o posterior |
| UI | Windows App SDK 2.7.0, WinUI 3: `TitleBar`, `NavigationView`, Mica, `MediaPlayerElement` |
| Compilación | Native AOT, self-contained, sin empaquetar (`WindowsPackageType=None`) |
| MVVM | CommunityToolkit.Mvvm 8.4 (generadores de código, compatibles con AOT) |
| Ajustes | `SettingsCard` de CommunityToolkit |
| Capas | `OtomachiClips.Core` (sin XAML, con pruebas) y `OtomachiClips.App` (XAML) |
| Motor | El mismo pipe y los mismos mensajes JSON |
| Biblioteca | C# lee `clips.db` (Microsoft.Data.Sqlite) con las mismas reglas de borrado seguro que el motor |
| Preferencias | `ui-prefs.txt` junto a la configuración del motor (ADR-024) |
| Instalador | Velopack (por usuario, sin administrador) |
| Actualizaciones | Velopack sobre GitHub Releases; se instalan solo cuando el usuario lo pide |

### Biblioteca: por qué no mensajes IPC nuevos

La biblioteca funciona **con el motor detenido** (listar, reproducir y borrar). Pedirla al motor
perdería eso. El precio es que dos lenguajes conocen la tabla `clips`. Se limita así:

- C# nunca crea ni migra el esquema; eso sigue siendo del motor (`otomachi-storage`, ADR-025).
- Lee columnas por nombre y rechaza un `user_version` mayor que el que conoce.
- Solo borra ficheros con extensión de clip dentro de la carpeta de la base de datos o la de salida
  configurada, resolviendo antes enlaces y `..`, con pruebas en los dos lenguajes.

## Alternativas

- **Rust con `windows-reactor`:** en preview; su API puede cambiar.
- **C++/WinRT:** tercer lenguaje y más complejidad.
- **Interfaz web en un WebView:** más procesos y memoria, y un estilo imitado.
- **Plantilla empaquetada (MSIX):** exige firma o modo desarrollador. Sin empaquetar no.

## Instalador, actualizaciones y CI

- `scripts/build-installer.ps1` compila el motor, publica la app con Native AOT y empaqueta con
  Velopack (`Setup.exe`, zip portable y paquete de actualización). Instala por usuario en
  `%LOCALAPPDATA%\OtomachiClips.Desktop`; la configuración (`%APPDATA%\OtomachiClips`) y los clips
  quedan fuera. Antes de actualizar o desinstalar se detiene el motor. Al desinstalar, además, se
  cierra la app que siga abierta (Velopack 1.2.161 no la detectó en la bandeja y dejaba la carpeta a
  medias) y se quita el autoarranque.
- Probado el 2026-11-27 en la laptop Intel: instalar en silencio, detectar y descargar 0.2.1 desde un
  feed local, «Reiniciar y actualizar», y desinstalar con la app en la bandeja y el motor grabando
  (sin restos de procesos, carpeta, autoarranque, accesos directos ni registro; la configuración y
  los clips se conservan).
- **Fuente de actualizaciones:** GitHub Releases de `martinmangos/Otomachi-Clips`, sin token (solo
  funciona si el repo y sus releases son accesibles sin autenticación). `OTOMACHI_UPDATE_URL`
  (carpeta o URL con el feed de Velopack) la sustituye para probar sin publicar.
- La app busca al arrancar y descarga en segundo plano. Instalar exige pulsar «Reiniciar y
  actualizar» en Ajustes: aplicar la actualización detiene el motor y con él el replay, así que
  nunca ocurre solo, ni al salir.
- Publicar es manual: `build-installer.ps1 -Version X.Y.Z` y subir `releases/` a un release de GitHub
  (por ejemplo con `dotnet vpk upload github`).
- **Firma:** `build-installer.ps1 -SignParams` pasa los argumentos a signtool. No hay certificado.
- **CI:** el trabajo `winui` compila el motor, pasa las pruebas de C# (incluido el contrato con el
  motor real) y genera el instalador.

## Notas de compilación (comprobadas)

- El SDK 10.0.400 trae `Microsoft.DotNet.ILCompiler` 10.0.11, con una vulnerabilidad alta
  (GHSA-p3jp-9v83-76w9); NuGet detiene la compilación. Se fija 10.0.404 en `global.json`.
- `vswhere.exe` debe estar en el `PATH` para el enlazado de Native AOT.
- `SettingsControls` arrastra el metapaquete del Windows App SDK; se excluyen los assets de IA/ML
  (`onnxruntime`, `DirectML`). La carpeta publicada baja de ~126 MB a ~87 MB (sin `.pdb`).
- `EnableMsixTooling=true` es necesario aun sin empaquetar: genera `OtomachiClips.pri`. Sin él, la app
  publicada falla con `Cannot locate resource from 'ms-appx:///MainWindow.xaml'`.

## Consecuencias

- El repositorio tiene dos toolchains: Cargo (motor) y .NET (UI).
- Los contratos IPC y de `clips.db` están implementados en Rust y en C#: un cambio toca los dos.

## Reglas de diseño

La marca vive en el panel lateral, no en la barra de título.

| Medida | Valor |
|--------|-------|
| Barra de título | Solo zona de arrastre, del alto exacto de los botones de ventana (32 px, de `AppWindow.TitleBar.Height`) |
| Panel lateral | 280 px; compacto (48 px) con la ventana por debajo de 1000 px |
| Columnas del panel | Marca, iconos y puntos centrados a 24 px; textos a partir de 48 px |
| Columna de página | Máximo 1000 px, centrada; margen de 56 px (24 px con menos de 800 px de página): `PageColumn` |
| Cabecera de página | 28 px arriba y 24 px abajo en todas, para que el título no salte |
| Rejilla de clips | `ClipGridLayout`: las tarjetas llenan la fila exacta, separadas 12 px |
| Estados de la rejilla | Resaltado y foco sobre el borde de la tarjeta (sin márgenes ni foco hacia fuera) |
| Ajustes | Pestañas (`SelectorBar`); todo control a la derecha mide 280 px; los interruptores no llevan texto al lado |
| Tarjetas de opción | `ChoiceList`: 12 px arriba y abajo del texto, 4 px entre tarjetas |
| Selector de fuentes | Tarjetas como las de clips (16:9 + 60 px), mínimo 204 px: 3 columnas ([ADR-034](034-visual-source-picker-and-plain-language.md)) |

Se verificó midiendo rectángulos por UI Automation a 100 % de escala, en 1200×780, en el mínimo
(760×560) y maximizada. **No** se verificó en otras escalas de pantalla ni en tema claro.

### Dos trampas encontradas

- **Native AOT y comprobaciones de tipo:** Windows puede devolver un objeto XAML como su clase base
  (`ItemsPanelRoot` llegaba como `Panel`) y `is ItemsWrapGrid` da falso sin ningún error. Se usa
  `[WinRT.DynamicWindowsRuntimeCast]` (necesita `WindowsSdkPackageVersion` 10.0.26100.87), o se guarda
  la referencia con tipo (el presentador de la ventana) en vez de convertirla.
- **XAML:** los errores del compilador tienen el formato `XamlCompiler error WMC...`. Hay que juzgar
  la publicación por el código de salida; filtrar por `: error` los oculta y se acaba probando un
  ejecutable anterior.

## Consumo

Reglas que salen de medir: `EngineMonitor` solo publica `Changed` si el estado cambió y la ventana
está visible; no se reasigna `Style` si es el mismo; la barra del búfer avanza de 5 en 5, porque cada
cambio de un `ProgressBar` se anima. La primera versión sin esas reglas gastaba 4,89 s de CPU cada
20 s con la ventana visible.

Medido el 2026-11-27 en la laptop Intel (i5-1335U, release, sin el motor, mediana de 3 muestras de
20 s): 1 proceso, 66 MB de working set privado, 91 MB de bytes privados, 0,05 s de CPU visible y
0,03 s en la bandeja.

Tamaños: carpeta publicada ~90 MB (sin `.pdb`), portable ~39 MB, instalador ~46 MB.
