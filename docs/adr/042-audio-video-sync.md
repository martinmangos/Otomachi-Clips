# ADR-042: sincronización de audio y video

- **Fecha:** 2026-11-29
- **Estado:** Herramienta lista y primera comparación con OBS en una laptop, repetida con el PC desbloqueado. **La app no cambia** (solo se corrige un comentario).
- **Relación:** [ADR-012](012-audio-aac-mux.md) (pista AAC), [ADR-035](035-benchmark-harness-and-frame-pacing.md) (banco).

## Decisión

- La carga emite un clic de 2 ms cada medio segundo (`gpu-workload --clicks`, carga con `clicks = true`) y anota cuándo lo reproduce la salida según el reloj de audio del dispositivo (`IAudioClock`), en el reloj QPC con el que se fechan los fotogramas. `--click-gaps` detiene además el sonido 2,3 s cada 4,2 s, para que la captura del sistema se quede sin nada que entregar.
- `tools/compare/avsync.py` sitúa cada clic del clip respecto a su imagen. La referencia de video es cuándo se vio cada fotograma en pantalla (estadísticas de DXGI) o, si no las hay, cuándo la carga lo entregó a Windows. **No se mezclan:** en una misma grabación dieron +37,0 y +13,4 ms.
- La condición E graba el sonido con OBS si se pasa `--desktop-audio`.
- **El banco marca error si más de la mitad de un clip repite el cuadro anterior** y la carga dibuja al menos al ritmo del clip; `avsync.py` rechaza esos clips.
- Los clips contienen todo lo que suene en el PC: se borran después de medir.

## Una primera tanda anulada: la pantalla estaba bloqueada

Con la sesión bloqueada Windows casi deja de componer el escritorio. Tras la primera grabación el PC se bloqueó y las 12 siguientes (en parejas y con silencios) **repitieron el 93–95 % de sus cuadros** sin que el banco lo marcara. Sus medidas de desfase se anularon, y el banco ahora marca esos clips como error. Los resultados siguientes vienen de la repetición, con el PC desbloqueado y la pantalla mantenida encendida.

## Resultados válidos

### El codificador AAC no retrasa el sonido

Un comentario del código daba por hecho ≈21 ms sin compensar. Clics en muestras conocidas salen **en la muestra exacta** (+0 en los cuatro), decodificando con FFmpeg. El MFT de Microsoft rechazó la entrada en coma flotante: probado con 16 bits. No se probó con otro decodificador.

### El MP4 conserva el inicio del audio

Se sospechó que perdía la separación (0–21 ms) entre la primera imagen y el primer bloque de audio. No: `sample_deltas` la suma a la duración del primer bloque, y desde el segundo cada uno cae en su momento; solo ese primer bloque suena desde 0. Una lista de edición la habría contado dos veces. La diferencia que lo sugería venía del análisis, que pegaba las muestras sin mirar sus tiempos (corregido).

### Desfase: la app y OBS no se distinguen

16 grabaciones alternadas (8 de la app y 8 de OBS 32.1.0 con NVENC y audio de escritorio), `world` a 60 fps, con silencios, 32 clips de ≈14 s con 16 clics o más cada uno; todas con referencia de pantalla, sin errores y con la carga a 60,0 fps. La app no repitió ningún cuadro; OBS, un 10,9 % de media (máximo 22,2 %). El reloj de composición midió 180 Hz antes y 165 Hz después.

Por grabación (media de sus 2 clips), en ms. Positivo = sonido por detrás de la imagen; IC 95 % de la media.

| | App | OBS |
|---|---|---|
| Frente al reloj de salida | **+23,2** [+19,6, +26,4]; de +14,4 a +30,2 | **+21,9** [+18,1, +25,7]; de +13,1 a +31,0 |
| Frente a la marca del loopback | −14,4 [−18,0, −11,3]; de −23,0 a −8,2 | −16,2 [−19,9, −12,6]; de −24,4 a −7,6 |
| Desviación entre grabaciones | 5,2–5,4 | 5,7–6,0 |
| Diferencia entre los 2 clips de una grabación (mediana; máximo) | **0,2; 3,4** | 7,5; 13,0 |

- **OBS menos app, por parejas:** −1,8 ms [−6,7, +3,1] (de −12,6 a +10,3 según la pareja). **Sin diferencia medible** en el desfase medio.
- En los dos, el desfase **cambia de una grabación a otra** (entre 15 y 18 ms de la menor a la mayor). Su causa no se ha aislado.
- Los 2 clips de una misma grabación de la app casi coinciden; en OBS **siempre** difirieron en 6,9 ms o más.

Como referencia, [ITU-R BT.1359-1](https://www.itu.int/dms_pubrec/itu-r/rec/bt/R-REC-BT.1359-1-199811-I!!PDF-E.pdf) sitúa el umbral en que se nota hacia 45 ms de sonido adelantado y 125 ms atrasado. Los 32 clips quedan dentro con cualquiera de los dos relojes (de +8,9 a +34,4 frente al de salida; ningún clip a más de 29 ms por delante frente al loopback). Son cifras frente a relojes de Windows, no lo que llega al oído.

### Continuidad tras un silencio

| | App | OBS |
|---|---|---|
| Dentro de un clip: desviación | 0,06–1,41 ms | 0,11–1,13 ms |
| Salto al volver de un silencio (media; máximo) | 1,0; 3,1 ms (28 silencios) | 1,0; 2,7 ms (27) |

Los saltos van en los dos sentidos (media con signo ≈ 0) y no se acumulan en clips de 14 s. Una grabación aparte con sonido continuo: desviación 0,1 ms y deriva −0,008 ms/s. No se midieron grabaciones largas.

### Los relojes de Windows no coinciden

Para un mismo clic, la hora que la captura del sistema (loopback) pone al sonido va **27–47 ms por detrás** de la hora en que el reloj de salida dice que sonó, en saltos de 10 ms según se abren los flujos. La app y cualquier grabadora reciben la del loopback. Un límite físico (un sonido no puede salir antes que lo que ya estaba en cola) no permite elegir: el reloj de salida quedó 20–41 ms después de ese límite y el loopback 58–68, y ambos cambiaron entre pasadas.

**Por eso no se da un desfase absoluto «de lo que se oye».** Haría falta grabar altavoces y pantalla desde fuera (micrófono y cámara); no se hizo.

## Observado en el código, sin medir en condiciones válidas

El audio toma como origen el instante en que la app **recibe** el primer fotograma, no el que Windows le pone. Esa diferencia solo se midió con la pantalla bloqueada (−3,0 a +2,4 ms); se probó a usar la marca de Windows y el cambio se retiró porque no se demostró que mejorara nada. **No se ha comprobado si explica la variación entre grabaciones.**

## Sin probar

Micrófono (grabaría la voz y la habitación: requiere permiso), cambiar o desconectar el dispositivo de audio, auriculares Bluetooth, grabaciones largas, Alt+Tab y otros equipos.
