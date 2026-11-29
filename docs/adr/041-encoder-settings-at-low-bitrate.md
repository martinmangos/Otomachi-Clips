# ADR-041: ajustes del codificador a bitrate bajo y con ruido

- **Fecha:** 2026-11-29
- **Estado:** Aceptado: **se mantienen los ajustes actuales** (ADR-031 §4 y valores por defecto del MFT).
- **Relación:** responde a la desventaja medida en [ADR-040](040-picture-quality.md).

## Contexto

Frente a OBS, la app quedaba por detrás en VMAF a 4 Mbps y en la escena con ruido (`bars`). Antes de ADR-041 el control de tasa se había elegido por lo bien que acierta el bitrate (ADR-031), no por la calidad.

Los flujos coinciden en lo básico con los de OBS (perfil Main, CABAC, un *slice*). La app usa 1 fotograma de referencia; OBS, 1 con QSV ligero, 2 con QSV y 3 con NVENC. En la escena con ruido a 6 Mbps, sus fotogramas clave son más pequeños (62 kB frente a 85–92 kB con el QSV de OBS).

## Método

Banco **sin captura**: los mismos fotogramas originales de `gpu-workload --reference` (90 de calentamiento y 600 medidos, con el corte de escena a mitad de un grupo) entran en `MfVideoEncoder` por la ruta de GPU, en la Intel UHD, y se miden con `quality.py`. Un cambio temporal en `configure.rs`, que no se versiona, leía cada ajuste de una variable de entorno y anotaba si el MFT lo aceptaba y qué valor devolvía. El programa y los resultados quedan en `benchmarks/results/2026-11-29-encoder` (fuera de git).

Control sin cambios frente a las grabaciones reales (VMAF): `world` a 6 Mbps 95,86 frente a 95,87; `bars` a 6 Mbps 95,40 frente a 95,50; `world` a 4 Mbps 90,74 frente a 89,13. **Los números sirven para comparar variantes entre sí.** Cada variante, una pasada.

## Resultados

VMAF medio / PSNR-Y (dB). Normal: `world` 4 Mbps 90,74 / 41,79; `bars` 6 Mbps 95,40 / 34,98.

| Ajuste | `world` 4 Mbps | `bars` 6 Mbps |
|---|---|---|
| 2 o 4 referencias; VBR sin límites; búfer de 2 o 4 s; sin baja latencia | sin efecto: en `world`, fotogramas decodificados idénticos | mismas cifras |
| VBR de baja latencia y VBR global | rechazados (`E_INVALIDARG`) | rechazados |
| CBR | 89,76 / 41,78 | 95,30 / 34,93 |
| Búfer de 0,5 s | 89,80 / 41,38 | 95,32 / 34,85 |
| Pico 3× | 89,80 / 41,38 (misma imagen que el anterior) | 94,68 / 34,64 |
| Perfil **High** (usa transformada 8×8) | 90,55 / 41,65 con un 5 % más de bits | **91,31 / 32,90** |
| Claves cada 2 s (Main) | 90,92 / 41,83 | 96,01 / 35,18 |
| Claves cada 2 s (High) | 91,77 / 41,81 | 90,76 / 32,59 |

### Calidad frente a velocidad (`CODECAPI_AVEncCommonQualityVsSpeed`)

La app no lo fija; el MFT devuelve 50. En la práctica tiene cuatro niveles: 0–20, 35–65 (idéntico al normal), 70–90 y 100.

| Nivel | `world` 4 Mbps | `bars` 6 Mbps |
|---|---|---|
| 0–20 | 90,30 / 41,66 | 95,09 / 34,98 |
| 35–65 (normal) | 90,74 / 41,79 | 95,40 / 34,98 |
| 70–90 | 87,52 / 40,45 | 99,95 / 38,48 |
| 100 | 87,84 / 40,62 | 99,98 / 38,82 |

Nivel 100 frente al normal en más bitrates (VMAF; PSNR-Y):

| | Normal | Nivel 100 |
|---|---|---|
| `world` 4 Mbps | 90,74; 41,79 | 87,84; 40,62 |
| `world` 6 Mbps | 95,86; 44,76 | 95,07; 44,43 |
| `world` 10 Mbps | 98,62; 48,28 | 98,63; 48,28 |
| `world` 16 Mbps | 99,11; 50,48 | 99,11; 50,40 (con un 7 % más de bits) |
| `bars` 6 Mbps | 95,40; 34,98 | **99,98; 38,82** |
| `bars` 16 Mbps | 99,99; 45,55 | 99,99; **50,31** |

**Por qué empeora `world`:** el nivel alto cambia el reparto entre fotogramas clave y el resto. En `world` a 4 Mbps las claves pasan de 44 a 35 kB: el PSNR-Y cae 2,4 dB en la clave y todavía 0,9 dB al final de cada segundo, y se pierde en las cuatro partes de la escena (sobre todo en el desplazamiento, −4,9 de VMAF). Con ruido ocurre al revés (de 60 a 86 kB). Forzar 1 referencia no lo evita (87,05), ni CBR (87,80) ni un búfer de 2 s (87,51). High con nivel 100 tampoco: 89,50 en `world` y 99,98 en `bars`.

## Decisión

**No se cambia ningún ajuste.**

- Ninguno mejora los casos débiles sin empeorar otro o el recorte del replay. Las claves cada 2 s ganan como mucho 0,6 de VMAF en Main y duplican la separación entre los puntos donde puede empezar un clip.
- El único salto grande (nivel alto, con ruido) perjudica a la escena parecida a un juego a 4 y 6 Mbps.
- Con el bitrate por defecto (16 Mbps) el nivel alto no cambia el VMAF medio en ninguna de las dos escenas; con ruido sí sube el PSNR 4,8 dB.
- **No se midió cuánto le cuesta al juego** el nivel alto. Antes de ofrecerlo como opción habría que medirlo.

## Lo que queda

- Hipótesis, sin demostrar: parte de la ventaja de OBS a 4 Mbps viene de que su QSV por defecto mira fotogramas por adelantado (*lookahead* de 60). Encaja con que su QSV ligero, sin él, quede por debajo de la app, y con que desactivar la baja latencia del MFT no cambie ni un fotograma. Usarlo exigiría el SDK de cada fabricante (oneVPL, NVENC, AMF) en lugar de Media Foundation: una ruta por fabricante, no abordada.
- Todo esto es el MFT de la Intel UHD de una laptop. Otros codificadores pueden responder distinto a los mismos ajustes; no se han probado, y la app no aplica reglas por modelo.
