# ADR-029: UI de escritorio = WinUI 3 (C#, .NET 10, Native AOT)

- **Fecha:** 2026-11-26
- **Estado:** Aceptado y completado el 2026-11-27. Sustituye a [ADR-006](006-ui-tauri2.md); Tauri quedó retirado.

## Contexto

El dashboard Tauri 2 ya imita Fluent con CSS (los tokens de `styles.css` copian los del tema oscuro de WinUI 3).
Queremos el estilo nativo real y menos consumo. El motor es otro proceso y habla por Named Pipe, así que la
UI se puede sustituir sin tocarlo (previsto en ADR-006).

Referencia medida del dashboard Tauri (release, este portátil, 20 s de muestra, motor aparte):
8 procesos (7 de WebView2), **133 MB** de working set privado, 204 MB de bytes privados, ~0,5 s de CPU
cada 20 s, igual con la ventana visible que en la bandeja.

## Decisión

| Tema | Decisión |
|------|----------|
| Lenguaje y runtime | C# sobre .NET 10 (LTS), SDK 10.0.404 o posterior |
| UI | Windows App SDK 2.7.0, WinUI 3: `TitleBar`, `NavigationView`, Mica, `MediaPlayerElement` |
| Compilación | Native AOT, self-contained, sin empaquetar (`WindowsPackageType=None`) |
| MVVM | CommunityToolkit.Mvvm 8.4 (generadores de código, compatibles con AOT) |
| Ajustes | `SettingsCard` de CommunityToolkit |
| Capas | `OtomachiClips.Core` (sin XAML, con pruebas) y `OtomachiClips.App` (XAML) |
| Motor | Sin cambios: mismo pipe y mismos mensajes JSON |
| Biblioteca | C# lee `clips.db` (Microsoft.Data.Sqlite) y porta las reglas de borrado seguro |
| Preferencias | Mismo `ui-prefs.txt`, para poder alternar entre ambas apps durante la transición |
| Instalador | Velopack (por usuario, sin administrador, preparado para actualizaciones) |

### Biblioteca: por qué no mensajes IPC nuevos

La biblioteca actual funciona **con el motor detenido** (listar, reproducir y borrar). Pedirla al motor
perdería eso. El precio es que dos lenguajes conocen la tabla `clips`. Se limita así:

- C# nunca crea ni migra el esquema; eso sigue siendo del motor (`otomachi-storage`, ADR-025).
- Lee columnas por nombre y rechaza un `user_version` mayor que el que conoce.
- Solo borra ficheros con extensión de clip dentro de la carpeta de la base de datos o la de salida
  configurada, resolviendo antes enlaces y `..`. Las pruebas de esas reglas se portan a C#.

## Alternativas

- **Rust con `windows-reactor`:** en preview; su API puede cambiar.
- **C++/WinRT:** tercer lenguaje y más complejidad.
- **Seguir con Tauri:** menos trabajo, pero mantiene WebView2 y un estilo imitado.
- **Plantilla empaquetada (MSIX):** exige firma o modo desarrollador. Sin empaquetar no.

## Notas de compilación (comprobadas)

- El SDK 10.0.400 trae `Microsoft.DotNet.ILCompiler` 10.0.11, con una vulnerabilidad alta
  (GHSA-p3jp-9v83-76w9); NuGet detiene la compilación. Se fija 10.0.404 en `global.json`.
- `vswhere.exe` debe estar en el `PATH` para el enlazado de Native AOT.
- `SettingsControls` arrastra el metapaquete del Windows App SDK; se excluyen los assets de IA/ML
  (`onnxruntime`, `DirectML`). La carpeta publicada baja de ~126 MB a ~87 MB (sin `.pdb`).
- `EnableMsixTooling=true` es necesario aun sin empaquetar: genera `OtomachiClips.pri`. Sin él, la app
  publicada falla con `Cannot locate resource from 'ms-appx:///MainWindow.xaml'`.

## Consecuencias

- Desaparecen WebView2 y sus procesos. El ahorro real se mide con el mismo script al terminar; no se
  da por supuesto.
- El repositorio pasa a tener dos toolchains: Cargo (motor) y .NET (UI).
- La lista de paridad (`docs/winui-parity.md`) quedó verificada y `apps/otomachi-desktop` se retiró
  el 2026-11-27 (tag local `tauri-final`); las voces están en `assets/sounds/`.

## Reglas de diseño

La estructura sigue a la app Tauri: la marca vive en el panel lateral, no en la barra de título.

| Medida | Valor |
|--------|-------|
| Barra de título | Solo zona de arrastre, del alto exacto de los botones de ventana (32 px, de `AppWindow.TitleBar.Height`) |
| Panel lateral | 240 px; compacto (48 px) con la ventana por debajo de 1000 px |
| Columnas del panel | Marca, iconos y puntos centrados a 24 px; textos a partir de 48 px |
| Columna de página | Máximo 820 px, centrada; margen de 32 px (20 px con menos de 700 px de página): `PageColumn` |
| Cabecera de página | 28 px arriba y 24 px abajo en todas, para que el título no salte |
| Rejilla de clips | `ClipGridLayout`: las tarjetas llenan la fila exacta, separadas 12 px |
| Estados de la rejilla | Resaltado y foco sobre el borde de la tarjeta (sin márgenes ni foco hacia fuera) |
| Ajustes | Todo control a la derecha mide 280 px; los interruptores no llevan texto al lado |

Se verificó midiendo rectángulos por UI Automation a 100 % de escala, en 980×720, en el mínimo
(680×560) y maximizada. **No** se verificó en otras escalas de pantalla. El 2026-11-28 se compactó
el layout a petición del usuario (panel 240, columna 820, márgenes 32, controles de Ajustes 240 y
rejilla de «Últimos clips» como la biblioteca); `ui-smoke.ps1` sigue pasando. El tema claro se
comprobó con `-LightTheme`, pero su aspecto es visual (ver `docs/winui-manual-checklist.md`).

### Dos trampas encontradas

- **Native AOT y comprobaciones de tipo:** Windows puede devolver un objeto XAML como su clase base
  (`ItemsPanelRoot` llegaba como `Panel`) y `is ItemsWrapGrid` da falso sin ningún error. Se usa
  `[WinRT.DynamicWindowsRuntimeCast]` (necesita `WindowsSdkPackageVersion` 10.0.26100.87), o se guarda
  la referencia con tipo (el presentador de la ventana) en vez de convertirla.
- **XAML:** los errores del compilador tienen el formato `XamlCompiler error WMC...`. Hay que juzgar
  la publicación por el código de salida; filtrar por `: error` los oculta y se acaba probando un
  ejecutable anterior.

## Resultado medido (2026-11-26)

Mismo script y portátil, binarios release. Memoria privada y CPU del proceso del dashboard y sus hijos,
sin el motor; el paréntesis `(~410-420 MB en ambos casos)` correspondía a otra métrica o configuración, no al consumo actual del motor: con los valores por defecto mide ~218 MB de bytes privados y ~68 MB de working set (medición del 2026-11-27 en `docs/PERFORMANCE.md`). Una sola pasada por escenario, muestras de 20 s.

| Medida | Tauri | WinUI 3 |
|--------|-------|---------|
| Procesos | 8 | 1 |
| Working set privado | 133 MB | 65 MB |
| Bytes privados | 204 MB | 88 MB |
| CPU en la bandeja | 0,42 s | 0,02 s |
| CPU visible, búfer llenándose | 0,52 s | 0,56 s |
| CPU visible, búfer lleno | no medido aparte | 0,09 s |

La primera versión WinUI gastaba 4,89 s de CPU visible y 102 MB: reasignaba estilos y redibujaba en cada
sondeo. Reglas que quedan:

- `EngineMonitor` solo publica `Changed` si el estado cambió y la ventana está visible.
- No reasignar `Style` si es el mismo.
- La barra del búfer avanza de 5 en 5: cada cambio de un `ProgressBar` se anima.

Tras el rediseño (perfil en tramos de 10 s): 0,00-0,05 s en reposo con el búfer lleno, ~0,3 s mientras se
llena y 87-89 MB de bytes privados. Usando la ventana con el ratón sube (hasta ~4,5 s por tramo y
~120 MB): una medida con la ventana en uso no sirve para comparar el reposo.

Tamaños: carpeta publicada ~91 MB (sin `.pdb`), portable 38,6 MB, instalador 46 MB.
