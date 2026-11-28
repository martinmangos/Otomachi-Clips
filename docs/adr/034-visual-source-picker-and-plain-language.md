# ADR-034: elegir qué grabar mirándolo, y menús sin lenguaje técnico

- **Fecha:** 2026-11-28
- **Estado:** Implementado
- **Relación:** amplía [ADR-029](029-ui-winui3.md); usa las mediciones de [ADR-033](033-per-pc-capability-detection.md).

## Contexto

Lo que se graba se elegía en una lista de texto (`Primary \\.\DISPLAY1 (0)`), con un interruptor aparte para ver ventanas. Esa lista incluía ventanas ocultas y la propia app. Los menús mostraban nombres de MFT, "búfer", "motor", "bitrate" y rutas. La referencia pedida es el selector de Discord: pestañas, miniaturas y opciones abajo.

## Decisión

### 1. Selector visual (`SourcePickerDialog`)

- Pestañas **Juegos y apps** (con «Juego automático» primero) y **Pantallas**. Cada tarjeta muestra una vista previa en vivo, el icono, el nombre del programa y el título de la ventana.
- Abajo, como en Discord: grabar el sonido del PC y la calidad. Nada cambia hasta **Grabar esto** (o doble clic).
- Se abre desde Inicio, Ajustes y la bandeja.
- 3 columnas desde 760×560; a 1200×780 se ven 2 filas completas.

### 2. Qué se lista

Solo las ventanas que muestra Alt+Tab ([reglas](https://devblogs.microsoft.com/oldnewthing/20071008-00/?p=24863): sin ventanas de herramientas ni auxiliares, y la representante de cada cadena de propietarios), sin las ocultadas por Windows (`DWMWA_CLOAKED`), las menores de 160×100 ni la propia app. Una entrada por ejecutable, con el título de su ventana más grande; el identificador sigue siendo `process:<exe>`.

El nombre visible sale de la descripción del ejecutable y el icono, de la miniatura del archivo en Windows. Los monitores se llaman «Pantalla N», con su tamaño en píxeles reales y el modelo del EDID ([`DisplayConfigGetDeviceInfo`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-displayconfiggetdeviceinfo)); una pantalla integrada se describe como tal, porque su nombre es un código de panel. El tamaño sale del modo de pantalla: el motor no es consciente de DPI y los rectángulos llegaban escalados (1536×960 en una pantalla de 1920×1200 al 125 %).

### Pantalla por defecto

Sin elección del usuario se graba la fuente `primary`: la pantalla que Windows tenga como principal. Antes era `monitor:0`, el primero de la enumeración, que en la laptop de prueba es la pantalla integrada aunque la principal sea la externa. Como «Juego automático», se vuelve a resolver cada 2 s: si cambia la principal en Windows (dos lecturas seguidas), la captura la sigue; el replay en memoria empieza de nuevo, igual que al cambiar de fuente a mano. En **Pantallas** es la primera tarjeta. Elegir una pantalla concreta, un programa o el juego automático la deja fija, y una configuración guardada no se modifica.

### 3. Vistas previas

Mensaje nuevo `GetSourcePreview { source_id }` → `SourcePreviewResponse { source_id, jpeg_base64? }`, con un JPEG de hasta 480 px de ancho. La fuente que se está grabando reutiliza el cuadro que el pipeline ya guarda; las demás se capturan con una sesión WGC de un solo cuadro, como máximo dos a la vez y **sin el bloqueo del servicio**, así que no frenan la grabación. Una ventana minimizada no se captura. Es la misma API que graba, así que la vista previa es lo que se grabará. La app no guarda las imágenes en disco.

### 4. Palabras

Se siguen las guías de [Fluent 2](https://fluent2.microsoft.design/content-design): palabras de uso diario y cada opción explica su efecto.

| Antes | Ahora |
|---|---|
| Búfer al 40 % | En memoria: 24 s de 1 min |
| Calidad (lista) | Tarjetas con FPS y lo que ocupa un clip |
| Códec + nombre del MFT | Formato del video: Compatible, Más nitidez, Lo más nuevo, con el aviso de lentitud |
| Motor conectado / Detener motor y salir | Todo listo / Dejar de grabar y cerrar |
| Rutas, pipe y encoder a la vista | «Información técnica», cerrada, al final de General |

Ajustes se divide en pestañas (**Grabación, Video, Sonido, Compartir, General**). Inicio muestra la vista previa de lo que se graba, el atajo como teclas y la memoria disponible en segundos.

## Comprobado (2026-11-28, laptop con dos pantallas, 100 % y 125 % de escala por monitor)

- Versión AOT publicada: abrir el selector, cambiar de pestaña, elegir la pantalla 2 (el motor registró el cambio) y elegir formato y calidad (un cambio enviado por elección). Sin errores en el log de la app.
- Rectángulos medidos: en las tarjetas de opciones, 12 px arriba y abajo del texto. En el selector, márgenes iguales a los lados y arriba y abajo, en 1200×780 y en 760×560.
- Pruebas: reglas de lista y nombres de monitores (Rust), textos de fuentes, calidad, formatos e Inicio (C#).

**Sin comprobar:** tema claro, escalas distintas, muchas ventanas a la vez, ventanas protegidas contra captura y un juego a pantalla completa exclusiva.

## Alternativas

- **`DwmRegisterThumbnail`:** miniaturas en vivo sin copiar cuadros, pero se dibujan encima de todo el XAML, sin recorte al desplazar.
- **`GraphicsCapturePicker` de Windows:** su resultado solo sirve en el proceso que lo abre; captura el motor, que es otro.
- **Capturar desde la app (`PrintWindow`):** falla con parte de las ventanas aceleradas y mostraría algo distinto de lo que graba el motor.
