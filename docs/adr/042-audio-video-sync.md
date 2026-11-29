# ADR-042: sincronización de audio y video

- **Fecha:** 2026-11-29
- **Estado:** Herramienta lista. **Medida incompleta:** solo una grabación con video válido; el resto se hizo con la pantalla bloqueada. **La app no cambia** (solo se corrige un comentario).
- **Relación:** [ADR-012](012-audio-aac-mux.md) (pista AAC), [ADR-035](035-benchmark-harness-and-frame-pacing.md) (banco).

## Decisión

- La carga emite un clic de 2 ms cada medio segundo (`gpu-workload --clicks`, carga con `clicks = true`) y anota cuándo lo reproduce la salida según el reloj de audio del dispositivo (`IAudioClock`), en el reloj QPC con el que se fechan los fotogramas. `--click-gaps` detiene además el sonido 2,3 s cada 4,2 s, para que la captura del sistema se quede sin nada que entregar.
- `tools/compare/avsync.py` sitúa cada clic del clip respecto a su imagen. La referencia de video es cuándo se vio cada fotograma en pantalla (estadísticas de DXGI) o, si no las hay, cuándo la carga lo entregó a Windows. **No se mezclan:** en una misma grabación dieron +37,0 y +13,4 ms.
- La condición E graba el sonido con OBS si se pasa `--desktop-audio`.
- **El banco marca error si más de la mitad de un clip repite el cuadro anterior** y la carga dibuja al menos al ritmo del clip; `avsync.py` rechaza esos clips.
- Los clips contienen todo lo que suene en el PC: se borran después de medir.

## Medidas anuladas: la pantalla estaba bloqueada

Con la sesión bloqueada Windows casi deja de componer el escritorio. Tras la primera grabación el PC se bloqueó, y las 12 grabaciones siguientes (6 en parejas y 6 con silencios, app y OBS) **repiten el 93–95 % de sus cuadros**. El banco no lo marcó y se descubrió por la prueba rápida. Quedan **anulados**, porque dependen del video:

- la variación del desfase entre grabaciones y las «dos posiciones» de los fotogramas;
- cualquier comparación de desfase entre la app y OBS;
- cuánto tarda en llegar el primer fotograma (ver abajo).

Hay que repetirlas con el PC desbloqueado y la pantalla encendida.

## Resultados válidos

### El codificador AAC no retrasa el sonido

Un comentario del código daba por hecho ≈21 ms sin compensar. Clics en muestras conocidas salen **en la muestra exacta** (+0 en los cuatro), decodificando con FFmpeg. El MFT de Microsoft rechazó la entrada en coma flotante: probado con 16 bits. No se probó con otro decodificador.

### El MP4 conserva el inicio del audio

Se sospechó que perdía la separación (0–21 ms) entre la primera imagen y el primer bloque de audio. No: `sample_deltas` la suma a la duración del primer bloque, y desde el segundo cada uno cae en su momento; solo ese primer bloque suena desde 0. Una lista de edición la habría contado dos veces. La diferencia que lo sugería venía del análisis, que pegaba las muestras sin mirar sus tiempos (corregido).

### Una grabación con video válido

Motor del repositorio, `world` a 60 fps, sin cuadros repetidos, 2 clips de ≈14 s con 30 clics cada uno. Frente al reloj de salida y con referencia de pantalla: **sonido +37,0 ms** (por detrás de la imagen) en los dos clips, desviación 0,1 ms, deriva −0,008 ms/s.

Como referencia, [ITU-R BT.1359-1](https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.1359-1-199811-I!!PDF-E.pdf) sitúa el umbral en que se nota hacia 45 ms de sonido adelantado y 125 ms atrasado. Es una sola sesión y una cifra frente a un reloj de Windows, no lo que llega al oído.

### Continuidad tras un silencio (solo audio)

Estas tandas se grabaron con la pantalla bloqueada. Valen para una cosa: dentro de un clip la referencia de video es una constante que se cancela, así que se ve si el audio **salta** al volver de un silencio.

| | App | OBS 32.1.0 (NVENC) |
|---|---|---|
| Salto al volver de un silencio (media; máximo) | 1,7; 3,1 ms (9 silencios) | 0,9; 2,1 ms (11) |

Los saltos van en los dos sentidos y no crecen. En el diseño de la app cada bloque se coloca por su propia marca de tiempo; no se midieron grabaciones largas.

### Los relojes de Windows no coinciden

Para un mismo clic, la hora que la captura del sistema (loopback) pone al sonido va **27–47 ms por detrás** de la hora en que el reloj de salida dice que sonó, en saltos de 10 ms según se abren los flujos. La app y cualquier grabadora reciben la del loopback. Un límite físico (un sonido no puede salir antes que lo que ya estaba en cola) no permite elegir: el reloj de salida quedó 20–41 ms después de ese límite y el loopback 58–68, y ambos cambiaron entre pasadas.

**Por eso no se da un desfase absoluto «de lo que se oye».** Haría falta grabar altavoces y pantalla desde fuera (micrófono y cámara); no se hizo.

## Observado en el código, sin medir en condiciones válidas

El audio toma como origen el instante en que la app **recibe** el primer fotograma, no el que Windows le pone. La única medida de esa diferencia (−3,0 a +2,4 ms) se hizo con la pantalla bloqueada. Se probó a usar la marca de Windows y el cambio se retiró: no se demostró que mejorara nada.

## Sin probar

Las parejas de sincronía y la comparación de desfase con OBS (a repetir), micrófono (grabaría la voz y la habitación: requiere permiso), cambiar o desconectar el dispositivo de audio, auriculares Bluetooth, grabaciones largas, Alt+Tab y otros equipos.
