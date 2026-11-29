# ADR-040: calidad de imagen frente a OBS

- **Fecha:** 2026-11-29
- **Estado:** Medidor listo; primera comparación en una laptop. **Corregido el mismo día:** la pérdida de color publicada primero era un sesgo del medidor (ver «El color»). Los clips ya declaran su color.
- **Relación:** completa la comparación de [ADR-039](039-comparison-with-obs.md).

## Decisión

La calidad se mide contra un **original sin pérdidas, fotograma a fotograma**:

- Cada fotograma de un clip lleva el número del fotograma de la carga. `gpu-workload --reference` vuelve a dibujar esos mismos fotogramas sin ventana (la escena depende solo del número, la semilla y la carga) y `tools/compare/quality.py` los compara con VMAF 0.6.1 (y su variante NEG), PSNR y SSIM. Los repetidos y perdidos no cuentan contra la calidad: los informa el banco por separado.
- El brillo se juzga con VMAF, PSNR-Y y SSIM. El **color se juzga aparte, a resolución completa contra el original** (24 fotogramas del clip, ampliando su color como hace un reproductor, con filtro bilineal y bicúbico). Un clip guarda el color a media resolución, y compararlo a ese tamaño favorece a quien lo redujo con el mismo filtro que la referencia.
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

**Color a resolución completa: app menos OBS** (dB de PSNR U y V; positivo = app mejor; peor y mejor de los cuatro ajustes de OBS, con el último clip de cada grabación)

| Mbps reales | 4,0 | 6,0 | 10,0 | 14,5 |
|---|---|---|---|---|
| Reproductor bilineal, U | −0,2 a +0,5 | 0,0 a +0,5 | 0,0 a +0,4 | 0,0 a +0,2 |
| Reproductor bilineal, V | −0,2 a +0,5 | +0,1 a +0,4 | +0,2 a +0,4 | +0,2 a +0,4 |
| Reproductor bicúbico, U | −0,4 a +0,3 | −0,4 a +0,2 | −0,4 a 0,0 | −0,4 a −0,3 |
| Reproductor bicúbico, V | −0,5 a +0,3 | −0,3 a +0,1 | −0,2 a 0,0 | −0,2 a −0,1 |

VMAF NEG (menos sensible al realzado) ordena las cinco igual que VMAF en los cuatro puntos.

## Resultados: escena con ruido (bitrate pedido; entre paréntesis, el real en Mbps)

| | 6 Mbps: VMAF / PSNR-Y | 16 Mbps: VMAF / PSNR-Y |
|---|---|---|
| **App** | 95,5 / 34,9 (6,2) | 100,0 / 45,6 (16,8) |
| OBS NVENC por defecto | 99,4 / 39,6 (6,0) | 98,8 / 50,5 (16,0) |
| OBS NVENC ligero | 98,9 / 42,5 (6,0) | 99,8 / 53,8 (16,0) |
| OBS QSV por defecto | 97,8 / 40,1 (5,9) | 99,8 / 51,2 (15,8) |
| OBS QSV ligero | 96,4 / 37,7 (6,2) | 98,8 / 49,8 (15,6) |

A 16 Mbps VMAF está en su tope y apenas distingue; PSNR sí. En color a resolución completa, a 16 Mbps la app queda 1,4 a 2,2 dB por debajo en U y V; a 6 Mbps, 2,0 a 3,9 dB por debajo en V, y en U entre 2,3 por debajo y 3,2 por encima. Aquí la luminancia de la app también es claramente peor, así que apunta a cómo codifica este contenido y no a la conversión de color.

## El color

**La primera versión de este ADR decía que la app perdía entre 1,3 y 4,9 dB de color antes de codificar. Era un error del medidor.** Medía PSNR U/V a media resolución contra una referencia reducida con un filtro de FFmpeg; las grabadoras con un filtro parecido puntuaban más. El «techo» de la app, que ni 45 Mbps movían, era la diferencia entre los dos filtros. La medida a resolución completa (arriba) no muestra ese déficit en la escena de juego: como mucho ±0,5 dB, y el signo cambia con el filtro del reproductor.

Lo que sí hace distinto la app, comprobado sacando la NV12 que entrega el procesador de vídeo de Direct3D 11 con 4 fotogramas originales en la Intel UHD de esta laptop, con un programa de diagnóstico fuera del repositorio:

- Luminancia: 62,7 dB frente a una conversión exacta. En zonas lisas, el color coincide en el 98,5–99,5 % de las muestras (fórmula, rango y redondeo bien).
- Reduce el color **sin filtrar en horizontal**: toma una columna de cada dos y promedia las dos filas (esa explicación reproduce su salida con 58,7 dB; una caja 2×2, con 45,5).
- Cinco configuraciones (uso normal, calidad y velocidad; la API de color antigua; el procesado automático) dan salidas idénticas byte a byte.

¿Ayudaría filtrar? Sin codificar, reconstruyendo RGB como un reproductor y comparando con el original (PSNR, dB):

| Reducción del color | Bilineal | Bicúbico |
|---|---|---|
| La actual (procesador de vídeo) | **37,35** | 37,60 |
| Filtro 1-2-1 (alternativa) | 37,14 | **37,86** |
| Caja 2×2 (la ruta por CPU de la app) | 36,87 | 37,21 |

**Decisión: no se cambia el conversor.** Filtrar no acerca la imagen al original de forma consistente (+0,26 o −0,21 dB según el reproductor) y exigiría una pasada de sombreado en el motor 3D, el que necesita el juego; su coste no se midió. La diferencia que queda es de carácter: sin filtro, un detalle de color de 1 px conserva todo su color o lo pierde según su columna, así que el texto fino de color se ve algo más dentado (apreciación propia sobre un fotograma ampliado). Si en movimiento llega a parpadear no se ha medido. La ruta por CPU (caja 2×2, centrada, en un formato que se lee como alineado a la izquierda) tampoco se cambió.

**Etiquetas, corregido:** la app produce BT.709 de rango limitado en las dos rutas, pero sus clips no lo declaraban. El MP4 incluye ahora la caja `colr` (`nclx`: primarios, transferencia y matriz BT.709, rango limitado) en H.264, HEVC y AV1. No depende del codificador ni usa la GPU. Comprobado con una grabación H.264: FFprobe lee `bt709/tv`, se decodifica sin errores, Windows lee sus propiedades y las medidas de calidad no cambian. HEVC y AV1, solo con la prueba unitaria del contenedor.

## Lectura

- **Escena de juego, desde 6 Mbps:** en VMAF medio la app y OBS quedan muy cerca (la app entre 0,5 por debajo y 1,7 por encima) y su peor 1 % es igual o mejor. En PSNR de luminancia OBS queda igual o por encima (hasta 2,4 dB), salvo frente a QSV ligero, donde están a ±0,3 dB. Las dos métricas no ordenan igual: no se puede decir que una se vea mejor.
- **A 4 Mbps la app queda por detrás** de OBS con NVENC (−3,4 y −4,7 VMAF) y con QSV por defecto (−1,8); solo supera a QSV ligero (+1,4).
- **Con contenido muy difícil (ruido) OBS es mejor:** a 6 Mbps la app queda hasta 7,6 dB por debajo en luminancia y por debajo en VMAF que los cuatro ajustes, aun gastando algo más de bits.
- **Color, escena de juego:** sin diferencia apreciable en la medida (±0,5 dB). Con ruido, la app queda por detrás en la mayoría de puntos, junto con la luminancia.
- Sobre el coste de ADR-039: la ventaja de la app en fps con todo en la Intel no viene de una imagen claramente peor en VMAF en la escena de juego, pero la comparación de calidad usó el QSV de OBS por su otra ruta.

## Límites

Una laptop, dos contenidos sintéticos y ningún juego real; el color a resolución completa usa 24 fotogramas del último clip de cada grabación; la GPU sin saturar; una sesión por punto; VMAF y PSNR no sustituyen a una prueba de visionado a ciegas, y el modelo VMAF 0.6.1 supone ver 1080p en un televisor. No se probaron HEVC ni AV1.

## Siguientes pasos

1. La desventaja a bitrates bajos y con ruido se investigó en [ADR-041](041-encoder-settings-at-low-bitrate.md): con Media Foundation no hubo un ajuste que la quitara sin empeorar otra cosa.
2. Probar con un juego real y, si se puede, un visionado a ciegas del texto fino de color.
