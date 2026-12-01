# ADR-050: informe de diagnóstico para reportar fallos

- **Fecha:** 2026-11-30
- **Estado:** Implementado. Probado con datos privados inventados en las pruebas automáticas y una vez en la app publicada, aislada, en una laptop. No probado en una instalación real ni en otros equipos.

## Contexto

Antes de que otras personas usen la app hace falta que puedan contar qué falló. Había tres huecos:

- Solo se conservaban el registro de la sesión actual y el de la anterior: dos reinicios después de un fallo lo borraban.
- Un cierre por error interno del motor (*panic*) iba solo a la salida de errores, que nadie ve cuando lo abre la app.
- Mandar los archivos a mano no es seguro: `ui-prefs.txt` tiene la **clave de subida**, y los registros llevan rutas con el nombre de usuario y, si se grababa una ventana por su título, **el título** (un chat, un documento).

## Decisión

### Registros

- Motor y app guardan **10 archivos de hasta 2 MB** cada uno (`engine.log` y `.1`–`.9`; igual `app.log`): 40 MB como máximo entre los dos. También se cambia de archivo durante una sesión larga, sin partir líneas.
- El motor registra los *panics* con su mensaje y el lugar del código. **No cubre** un cierre dentro de un controlador gráfico o de Windows: eso no pasa por el motor.

### «Exportar diagnóstico» (Ajustes → General)

Crea un ZIP donde la persona elija. **Nada lo envía**; no hay telemetría.

| Lleva | |
|---|---|
| `registros/` | solo `engine.log` y `app.log` con sus 9 anteriores, por nombre exacto |
| `equipo.txt` | versión, Windows, procesador, memoria, espacio libre, pantallas y estado de la grabación |
| `ajustes.txt` | **lista de ajustes permitidos**: uno nuevo queda fuera hasta que se añada |
| `codificadores.json` | el resultado de la detección de codificadores |
| `LEEME.txt` | qué lleva, qué no y qué puede verse |

No lleva clips, miniaturas, sonido, `clips.db` ni `ui-prefs.txt`.

### Lo que se oculta

Todo el texto pasa por un filtro, línea a línea:

- La clave de subida y la dirección y el nombre de tu servidor.
- Los títulos de ventana: tras `window:`, `Window {` y `window not found:` se oculta **el resto de la línea**, porque nada marca dónde acaba un título.
- Direcciones web y correos.
- La carpeta de usuario (`%USERPROFILE%`), los nombres de otros usuarios, el del equipo y el tuyo.
- La carpeta de clips elegida, cualquier otra ruta de un disco (salvo las de Windows y Programas) y las rutas de red.

Se prefiere ocultar de más. Dos mensajes de depuración de la captura escribían el título **sin nada que lo identificara**; ya no lo escriben.

**Límites.** El filtro reconoce formas conocidas: un mensaje nuevo que ponga un dato privado sin ellas pasaría. Quedan a la vista los nombres de los programas grabados (`juego.exe`), el modelo de las pantallas y las horas de uso. Los registros que quedan en el propio PC siguen sin filtrar. Por eso `LEEME.txt` invita a revisarlo antes de enviarlo.

## Alternativas

- **Enviar los informes solos o recoger telemetría:** descartado; no se recoge nada sin que la persona lo pida.
- **Copiar la carpeta de configuración entera:** descartado; incluye la clave de subida y archivos que no hacen falta.
- **Leer el registro de eventos de Windows** para los cierres nativos: pendiente; añade datos de otros programas que habría que filtrar.

## Verificación

- Pruebas de C#: cada forma de título, ruta, nombre, dirección y secreto; que no se oculte lo útil (GPU, versión del controlador, monitores, `process:juego.exe`); y que un informe con datos inventados contenga solo los archivos de la tabla y ninguno de esos datos.
- Pruebas de Rust: rotación, límite de tamaño y que un *panic* quede escrito.
- En la app publicada (Native AOT), con ajustes aislados y una ventana inventada como fuente: la tarjeta queda alineada con las demás a dos anchos; el botón abre el diálogo de Windows y el ZIP guardado no tenía el título, el servidor, la clave, la carpeta, el usuario, el nombre del equipo, correos, direcciones ni rutas de disco. No se comprobaron el aviso, la apertura de la carpeta ni cancelar.

**Cómo aislar esa prueba:** el motor **no** lee `OTOMACHI_PIPE`, `OTOMACHI_CONFIG` ni `OTOMACHI_DB`; solo la app. Si la app arranca el motor, este usa los ajustes y registros reales. Hay que arrancarlo aparte con `--pipe \\.\pipe\<nombre> --config <ruta> --output-dir <carpeta>`, comprobar que escucha y abrir una copia de la app sin `otomachi-engine.exe` al lado. En el primer intento no se hizo así: dos motores usaron los ajustes reales, rotaron sus registros y capturaron en memoria menos de un segundo antes de cerrarse. Los registros se restauraron.
