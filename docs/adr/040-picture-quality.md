# ADR-040: calidad de imagen frente a OBS

- **Fecha:** 2026-11-29
- **Estado:** Medidor listo; primera comparación en una laptop. Hallada una pérdida de color en la app, sin corregir.
- **Relación:** completa la comparación de [ADR-039](039-comparison-with-obs.md).

## Decisión

La calidad se mide contra un **original sin pérdidas, fotograma a fotograma**:

- Cada fotograma de un clip lleva el número del fotograma de la carga. `gpu-workload --reference` vuelve a dibujar esos mismos fotogramas sin ventana (la escena depende solo del número, la semilla y la carga) y `tools/compare/quality.py` los compara con VMAF 0.6.1 (y su variante NEG), PSNR y SSIM. Los repetidos y perdidos no cuentan contra la calidad: los informa el banco por separado.
- El medidor **averigua** con qué fórmula convirtió color cada grabadora (BT.709 o BT.601, rango limitado o completo) y convierte el original con esa misma. El clip no se toca. La franja del marcador queda fuera.
- La escena `world` (`world.hlsl`) imita un juego: suelo con textura, cámara que camina, gira de golpe, se detiene y se desplaza, columnas de color con bordes nítidos, esferas, partículas e interfaz con texto de 2 px. Se repite cada 600 fotogramas, y de cada clip se comparan los fotogramas de 600 consecutivos de la fuente: el mismo contenido para todas, empiece donde empiece el clip.
- Segundo contenido, de esfuerzo: la escena anterior (`bars`), con un bloque de ruido.

`quality.py check` demuestra sobre cualquier tanda que la medida vale. En los clips de prueba:

| Comprobación | App | OBS (NVENC) |
|---|---|---|
| Copia sin pérdidas del original: PSNR-Y / SSIM / VMAF | 60,0 (tope) / 1,00000 / 99,3 | 60,0 (tope) / 1,00000 / 98,9 |
| PSNR contra su propio original | 47,2 | 50,0 |
| Contra el fotograma siguiente | 28,2 | 24,2 |
| Contra el original desplazado 2 px | 25,8 | 25,5 |
| BT.709 limitado frente a la siguiente fórmula (PSNR-Y) | 51,0 frente a 37,5 | 51,5 frente a 37,6 |

## Qué se midió

1920×1080 a 60 fps, carga fija en la Intel con la GPU lejos del límite. App `2e72d37` y OBS 32.1.0 en cuatro ajustes (los de ADR-039): NVENC por defecto y ligero, y QSV de la Intel por defecto y ligero. **QSV se midió con OBS ejecutándose en la NVIDIA** (su codificador QSV antiguo), no en la configuración «todo en la Intel» del coste. `world` a 4, 6, 10 y 16 Mbps; `bars` a 6 y 16. Una grabación y 2 clips por punto: 60 clips, todos legibles; OBS no informó cuadros sin codificar por encima del 0,2 %.

La app codifica en VBR con pico limitado (ADR-031 §4) y OBS en CBR, así que **con el mismo objetivo no gastan lo mismo**: en `world` la app escribió 3,96 / 5,70 / 9,43 / 15,05 Mbps y OBS entre un 1,5 % menos y un 0,5 % más de lo pedido. Las tablas de `world` comparan **al mismo bitrate real**, interpolando (lineal en el logaritmo del bitrate) solo entre puntos medidos.

Entre los 2 clips de una grabación de `world`: VMAF varía como mucho 0,23 y PSNR 0,19 dB; el peor 1 % de VMAF (p1), hasta 1,7. Los dos clips son de la misma sesión: no miden la variación entre sesiones.

## Resultados: escena de juego

**VMAF medio** (percibida, 0–100)

| Mbps reales | 4,0 | 6,0 | 10,0 | 14,5 |
|---|---|---|---|---|
| **App** | 89,4 | 96,2 | 98,7 | 99,1 |
| OBS NVENC por defecto | 94,0 | 96,6 | 98,8 | 99,0 |
| OBS NVENC ligero | 92,7 | 95,8 | 98,6 | 98,6 |
| OBS QSV por defecto | 91,2 | 96,0 | 97,8 | 98,1 |
| OBS QSV ligero | 88,0 | 94,5 | 98,3 | 98,3 |

**VMAF del peor 1 % de los fotogramas**

| Mbps reales | 4,0 | 6,0 | 10,0 | 14,5 |
|---|---|---|---|---|
| **App** | 80,8 | 90,3 | 95,1 | 96,5 |
| OBS NVENC por defecto | 82,3 | 90,0 | 94,5 | 95,5 |
| OBS NVENC ligero | 71,7 | 84,8 | 92,8 | 93,6 |
| OBS QSV por defecto | 76,2 | 88,4 | 93,7 | 95,2 |
| OBS QSV ligero | 76,8 | 85,3 | 93,3 | 94,8 |

**PSNR de luminancia** (dB)

| Mbps reales | 4,0 | 6,0 | 10,0 | 14,5 |
|---|---|---|---|---|
| **App** | 41,6 | 45,1 | 48,5 | 50,3 |
| OBS NVENC por defecto | 44,9 | 47,5 | 50,0 | 51,8 |
| OBS NVENC ligero | 43,9 | 46,5 | 49,1 | 50,8 |
| OBS QSV por defecto | 42,8 | 46,3 | 49,4 | 51,1 |
| OBS QSV ligero | 41,0 | 45,3 | 48,2 | 50,4 |

**PSNR de color** (dB, U / V)

| Mbps reales | 4,0 | 6,0 | 10,0 | 14,5 |
|---|---|---|---|---|
| **App** | 40,4 / 40,9 | 42,1 / 42,3 | 43,3 / 43,2 | 43,8 / 43,6 |
| OBS NVENC por defecto | 43,3 / 44,0 | 45,1 / 45,8 | 47,0 / 47,4 | 48,2 / 48,4 |
| OBS NVENC ligero | 42,5 / 43,1 | 44,5 / 44,9 | 46,7 / 46,9 | 48,1 / 48,2 |
| OBS QSV por defecto | 42,6 / 43,1 | 44,8 / 45,2 | 47,4 / 47,5 | 48,5 / 48,5 |
| OBS QSV ligero | 41,8 / 42,3 | 44,3 / 44,8 | 46,4 / 46,7 | 48,1 / 48,2 |

VMAF NEG (menos sensible al realzado) ordena las cinco igual que VMAF en los cuatro puntos.

## Resultados: escena con ruido (bitrate pedido; entre paréntesis, el real en Mbps)

| | 6 Mbps: VMAF / PSNR-Y | 16 Mbps: VMAF / PSNR-Y |
|---|---|---|
| **App** | 95,5 / 34,9 (6,2) | 100,0 / 45,6 (16,8) |
| OBS NVENC por defecto | 99,4 / 39,6 (6,0) | 98,8 / 50,5 (16,0) |
| OBS NVENC ligero | 98,9 / 42,5 (6,0) | 99,8 / 53,8 (16,0) |
| OBS QSV por defecto | 97,8 / 40,1 (5,9) | 99,8 / 51,2 (15,8) |
| OBS QSV ligero | 96,4 / 37,7 (6,2) | 98,8 / 49,8 (15,6) |

A 16 Mbps VMAF está en su tope y apenas distingue; PSNR sí.

## La app pierde color antes de codificar

En `world`, la app tiene el color más bajo en todos los puntos: **1,3 a 4,9 dB** por debajo de OBS, y la distancia crece con el bitrate. Una grabación aparte de la app a 60 Mbps pedidos (44,7 reales) lo aísla:

| App, bitrate real | PSNR-Y | PSNR-U | PSNR-V |
|---|---|---|---|
| 15,0 Mbps | 50,5 | 43,8 | 43,6 |
| 44,7 Mbps | **53,5** | **44,2** | **43,8** |

La luminancia sube 3 dB y el color casi nada. En H.264 la cuantización del color sigue a la de la luminancia, así que esto indica que el error **ya está en la imagen que recibe el codificador** (la conversión RGB→NV12 con el procesador de vídeo de Direct3D 11, `gpu/converter.rs`). No se ha comprobado volcando esa imagen ni se ha aislado la causa. Se descartó que sea solo la posición de las muestras de color: ni convirtiendo el original con posiciones o filtros distintos se acerca la app a OBS. El techo depende del contenido: en `bars`, a 16 Mbps, la app llega a ≈49 dB.

A simple vista (un fotograma ampliado 4×, a 16 Mbps, apreciación propia y no una prueba a ciegas) la diferencia es **leve**: bordes algo más sucios en el texto rojo fino; en un borde grande de color no se distingue.

La app usa BT.709 de rango limitado, igual que OBS, pero **sus clips no lo declaran** (OBS sí). Un reproductor que suponga BT.709 para HD los muestra bien; no hay garantía de que todos lo hagan.

## Lectura

- **Escena de juego, desde 6 Mbps:** en VMAF medio la app y OBS quedan muy cerca (la app entre 0,5 por debajo y 1,7 por encima) y su peor 1 % es igual o mejor. En PSNR de luminancia OBS queda igual o por encima (hasta 2,4 dB), salvo frente a QSV ligero, donde están a ±0,3 dB. Las dos métricas no ordenan igual: no se puede decir que una se vea mejor.
- **A 4 Mbps la app queda por detrás** de OBS con NVENC (−3,4 y −4,7 VMAF) y con QSV por defecto (−1,8); solo supera a QSV ligero (+1,4).
- **Con contenido muy difícil (ruido) OBS es mejor:** a 6 Mbps la app queda hasta 7,6 dB por debajo en luminancia y por debajo en VMAF que los cuatro ajustes, aun gastando algo más de bits.
- **Color:** peor en la app; es lo más claro y lo más fácil de atribuir a la app.
- Sobre el coste de ADR-039: la ventaja de la app en fps con todo en la Intel no viene de una imagen claramente peor en VMAF en la escena de juego, pero la comparación de calidad usó el QSV de OBS por su otra ruta.

## Límites

Una laptop, dos contenidos sintéticos y ningún juego real; la GPU sin saturar; una sesión por punto; VMAF y PSNR no sustituyen a una prueba de visionado a ciegas, y el modelo VMAF 0.6.1 supone ver 1080p en un televisor. No se probaron HEVC ni AV1.

## Siguientes pasos

1. Encontrar dónde pierde color la conversión de la app (volcar la NV12 y compararla) y corregirlo sin subir el coste de grabar.
2. Declarar BT.709 y el rango en los clips.
3. Repetir a 4 Mbps y con ruido tras esos cambios; probar con un juego real.
