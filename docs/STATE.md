# OtomachiClips — Project State

**Última actualización:** 2026-12-03

**Plataformas de desarrollo:** Windows 11. Laptop Intel (i5-1335U, Intel UHD, 1920×1200 a 60 Hz, Rust 1.100.0, Visual Studio 2026, SDK 10.0.26100, .NET 10.0.404) y un equipo de escritorio NVIDIA.

## Hitos

| Hito | Estado | Notas |
|------|--------|-------|
| M0 — Investigación y arquitectura | ✅ | Workspace, docs y contratos base. |
| M1 — Captura de vídeo | 🟡 | WGC de monitor, ventana, proceso y «juego automático», con recuperación (ADR-020/026). Pendiente: respaldo DXGI. |
| M2 — Codificación | ✅ | H.264/HEVC/AV1 por Media Foundation, hardware asíncrono y ruta GPU sin copia a CPU (ADR-017/021/026), con ruta elegida por adaptador y probada al arrancar (ADR-031). AMD sin probar. |
| M3 — Audio | ✅ | Loopback y micrófono mezclados en AAC-LC (ADR-011/012/023). Pendiente: audio por proceso y reconexión. |
| M4 — Replay buffer | ✅ | Buffer circular con asignación a demanda, caducidad y guardado sin duplicar paquetes. |
| M5 — Motor persistente e IPC | ✅ | Named Pipes con framing. |
| M6 — UI | ✅ | WinUI 3 con Native AOT (ADR-029). Comprobaciones a mano en `winui-verificacion.md`. |
| M7 — Multi-GPU | 🟡 | [ADR-031](adr/031-hardware-encoding-by-adapter.md) y [ADR-033](adr/033-per-pc-capability-detection.md) implementados y medidos en una híbrida Intel + NVIDIA. Falta la matriz: AMD, escritorio NVIDIA, Intel Arc y juegos reales. Los probadores envían `otomachi-engine --diagnose-encoders`. |
| M8 — Performance Governor | ✅ | Máquina de estados con histéresis. |
| M9 — Biblioteca y almacenamiento | ✅ | SQLite versionado, miniaturas, borrado seguro y control de disco lleno (ADR-025). |
| M10 — Calidad de producto | 🟡 | Atajo global, configuración persistente, autoarranque, bandeja, aviso con voces, subida a Media Host, instalador y actualizaciones. Pendiente: firma, publicar el primer release, telemetría local. |

## 2026-12-03 — Memoria de captura y del dashboard

- En pausa se liberan las sesiones de captura, codificación y audio. El replay sigue disponible durante su ventana configurada y caduca aunque no se guarde.
- WGC libera sus referencias a COM y retira el manejador de eventos al cerrar. El codificador reserva superficies NV12 a medida que las necesita, dentro del límite existente.
- Los guardados leen el video y audio comprimidos del replay sin duplicarlos. Los huecos de audio se representan por su posición temporal y se rellenan por bloques pequeños al codificar.
- La bandeja retrasa la creación de la ventana y la lectura de la biblioteca hasta abrir el dashboard. Las tarjetas cargan las miniaturas al entrar en la cuadrícula y las sueltan al salir.

## 2026-12-03 — Endurecimiento de producción

- El guardado comparte paquetes sin bloquear la captura durante la escritura o el alta en SQLite. Usa temporales exclusivos y preserva archivos de otras aplicaciones.
- El engine registra recursos de captura y, a petición, presupuestos gráficos. Se cerró el ciclo de vida del preview, de WIC y de las suscripciones de presión y suspensión.
- La cualificación de sesiones reales de 1, 8, 24 y 72 horas queda pendiente. El método, resultados y límites están en el [informe de ingeniería](testing/production-hardening-report.md).

## 2026-12-03 — Compartir clips con Otomachi (ADR-028)

- «Compartir» solo pide la clave de acceso. El destino sale de la configuración de compilación.
- Los clips se suben desde la biblioteca y el reproductor. La API indica el tamaño de cada trozo y cuántos se pueden enviar a la vez. La app consulta los trozos pendientes al recuperar un fallo y permite cancelar la subida.

## 2026-12-01 — Grabar en una GPU elegida (ADR-054)

- El motor puede grabar en cualquiera de las dos GPU sin importar cuál da Windows al proceso, y sin reiniciarse. Sabe qué GPU maneja cada pantalla (la configuración de pantallas de Windows lo dice; DXGI no).
- Con Roblox real, grabar desde la GPU que dibuja el juego casi no cuesta FPS (−1 % a 0 %); grabar desde la otra cuesta entre −37 % y −47 %. Por eso **no se prueba la otra GPU en caliente**; si la grabación se entrecorta, la app avisa y sugiere qué ceder.
- `--diagnose-gpus` da el informe de una PC: conexión de GPU y pantallas, y una prueba de captura y codificador en cada GPU. Pendiente: AMD, escritorio, Overwatch con la integrada, limitar FPS.

## 2026-11-30 — Grabar en la GPU que dibuja (ADR-053)

- Medido con un juego en la dedicada: grabando la pantalla en la integrada, 77 FPS; en la dedicada, 96; sin grabar, unos 162.
- En PCs con dos GPU el motor graba en la que dibuja lo grabado y cambia solo; en Ajustes se puede fijar. Con una GPU no cambia nada.
- Probado con adaptadores reales y una carga sintética: subir, volver a los 2 minutos, relevo tras matar el proceso y apagado limpio.
- **Pendiente:** repetir los FPS con un juego y la versión final; el 30–40 % que sigue costando grabar no tiene causa establecida; AMD sin probar.
- **2026-12-01:** con la pantalla principal en la GPU dedicada (otro puerto USB-C), el proceso nuevo graba en ella, el supervisor no se activa y el cambio automático no actúa. Con Overwatch al máximo grabar así sale entrecortado (33–44 de 60). Falta poder elegir la integrada de forma explícita. Detalle en ADR-053.

## 2026-11-30 — Cambiar ajustes con el programa ausente y selector vacío (ADR-052)

- Con el programa elegido cerrado o minimizado, cualquier ajuste que reinicia la captura se rechazaba. Ahora se guarda y la app espera al programa.
- El selector podía quedar vacío si marcaba la pestaña antes de que llegara la lista. Corregido, con indicador de carga.
- La ventana ausente y la falta de codificador se explican en español llano.
- «Guardar clip» espera a que haya video; guardar antes ya no deja un aviso técnico fijo.
- **Pendiente:** aceptar en el selector un programa minimizado, y no reintentar sin fin un fallo de codificación.

## 2026-11-30 — Grabar el Explorador y las imágenes muy anchas (ADR-051)

- Elegir Windows Explorer capturaba el escritorio de las dos pantallas (4480×1440), que ningún codificador H.264 aceptó: la app quedaba sin grabar. Ya nunca se elige el escritorio y gana la ventana que ofrece el selector.
- Lo que supera el máximo del formato (4096 en H.264) se reduce en vez de fallar.
- En Inicio queda solo «Guardar clip»; qué grabar se cambia desde la vista previa.

## 2026-11-30 — Diagnóstico para reportar fallos (ADR-050)

- Motor y app guardan 10 registros de hasta 2 MB (antes 2 sesiones), y el motor anota sus *panics*.
- «Exportar diagnóstico» (Ajustes → General) crea un ZIP local sin clips ni sonido, ocultando clave, servidor, títulos de ventana, usuario, equipo y rutas. Nada lo envía.
- Probado con datos inventados y una vez en la app publicada y aislada. **Pendiente:** instalación real, otros equipos y los cierres dentro de un controlador.

## 2026-11-29/30 — Pruebas de resistencia (ADR-049)

- Nuevo `otomachi-bench soak`: grabación larga con recursos en el tiempo, clips periódicos y parones. Tandas moderadas de 30 y 60 min completas, sin parones; la memoria privada pasa de 303 a 306 MB, **sin poder descartar aún una fuga lenta.**
- En la de 30 min se perdió un 0,18 % de cuadros en dos momentos en que algo más cargó el PC; en la de 60, un 0,008 % (2 de 26.467), sin que esa carga lo explique. El control de ritmo no descartó ninguno en esa hora.
- **No se sabe** si en esas tandas los cuadros no los entregó Windows o los descartó la captura. Ahora, en modo de diagnóstico, se anota cada entrega y su destino; comprobado en 1 minuto, falta una tanda larga.
- Una tanda cortada a los 33 min (cambió la pantalla capturada y se cerró la sesión; no se sabe qué lo inició) salió igual de limpia hasta entonces: 1 cuadro perdido de 13.934.
- La zona térmica de Windows no sirve (27,9 °C con 120 W). La temperatura del procesador se lee ahora por el controlador de ASUS ya instalado, solo lectura y sin administrador (aprobado). Bajo carga se queda en 95 °C.
- La vigilancia detiene el banco a 97 °C (máximo de Intel: 100 °C) y, con `-RequireCpu`, si no puede leerla. Solo equipos ASUS; no va en la app.
- **Pendiente:** compararla con G-Helper en pantalla antes de estrés máximo sin supervisión.

## 2026-11-29 — Intervalo de entrega de 13,9 ms (ADR-048)

- Se probó pedir cuadros a Windows cada 13,9 ms para repartirlos mejor con juegos rápidos. **Descartado; la app no cambia.**
- Con un juego a 60 fps o menos perdía cuadros: con la Intel saturada, las 12 grabaciones (0,4–23 %); la app perdió 1 cuadro en las otras 12. Sin saturar, hasta un 12 %.
- Con juegos rápidos mejoraba en unos casos y empeoraba en otros, según el reloj de composición.
- La simulación sobre capturas de la sonda no predijo la pérdida: sirve para proponer, no para aprobar.
- **Pendiente:** la regularidad con fuentes rápidas.

## 2026-11-29 — Cuadros que llegan tarde (ADR-047)

- Los 165 Hz de composición se pueden provocar (pantalla principal por debajo de 180 Hz) y **no causaban** las pérdidas: 0 de 8.704.
- Con la GPU saturada, un cuadro podía llegar tras repetir el turno y descartarse. Ahora no se repite antes de 33 ms. En grabaciones, 3 pérdidas antes y 0 después: **muy pocas para demostrarlo**; sin coste observado.
- Cadencias a 60 fps y grabación a 120: sin diferencias atribuibles al cambio.
- **Pendiente:** regularidad con fuentes rápidas y, grabando a 120 con una fuente de 180, 8–10 % de repetidos cuando quedan ≈120 entregas por segundo (ya ocurría antes).

## 2026-11-29 — Un clip con un cuadro fuera de orden (ADR-046)

- 1 clip de 1.183 (en una ruta de prueba, no en la de la app). **No se reprodujo; causa sin establecer.**
- En este equipo no se observó que Windows reescriba un cuadro devuelto antes de que la GPU lo lea (275 lecturas forzadas) ni que entregue imágenes desordenadas (43.163 entregas con parones). `otomachi-bench hazard` repite lo primero en otros equipos.
- El banco conserva ahora los clips que fallan la validación.

## 2026-11-29 — Grabar con la otra GPU (ADR-045)

- Con la carga en la Intel saturada, las dos rutas hacia la NVIDIA rinden peor que la de la app (136,5 fps): todo en la NVIDIA 128,1 fps y 1 % low de 111 a 65; solo codificar allí 128,1 fps y 1 % low 102. Codificar fuera quita el frenazo de la carga, pero mover los cuadros cuesta más. **La app no cambia.**
- Los MFT de NVIDIA solo se activan si el proceso corre en la GPU de alto rendimiento; para medirlo hay una compilación solo del banco.
- **Pendiente:** con la carga en la NVIDIA la tanda quedó incompleta (la vigilancia térmica la detuvo dos veces). Un clip de `Split` salió con un cuadro fuera de orden; causa no establecida, posiblemente compartida con la ruta sin copia de la app.

## 2026-11-29 — Coste por etapas (ADR-044)

- Cortes del motor solo para el banco. Con la Intel saturada, a 1080p (11,0 % de fps): **capturar ≈ 50–58 %, codificar ≈ 32–36 %, convertir ≈ 15 %**; las etapas suman aproximadamente.
- La parte de captura es `dwm.exe` en el 3D (≈0,4 ms de GPU por entrega, proporcional a las entregas). Retenerlos sin copia no cuesta. **Pedir menos entregas se probó y se descartó:** +0,9 % de fps a cambio de peor 1 % low y clips con hasta 5,9 % repetidos. El intervalo adaptativo actual se mantiene (pedir cada composición cuesta 2,9 % más).
- Codificar no usa el 3D, pero la carga dibuja más lento mientras tanto (corrige ADR-037).
- El inventario del banco registra qué GPU maneja cada pantalla: en esta laptop, las dos van por la Intel.

## 2026-11-29 — PresentMon y coste con la GPU saturada (ADR-043)

- PresentMon integrado en el banco (solo se eleva su ejecutable firmado) y validado contra el registro de la carga. Vigilancia térmica sin administrador; **la temperatura del procesador sigue sin medirse**.
- Carga sin límite en la Intel, fps perdidos frente a no grabar: **1080p** app 10,8 %, motor anterior a ADR-038 14,8 %, OBS en la NVIDIA 14,7 %; **720p** app 6,4 %, **OBS 4,6 % (gana OBS)**. La app abierta sin grabar no cuesta nada medible.
- **Corrige ADR-039:** en pantalla, la ventaja de 1 % low de la app a 1080p es mucho menor que la medida entre `Present`, y a 720p la tiene OBS. Los clips de OBS repiten un 7–8 % de cuadros; los de la app, ninguno de mediana.
- Reparto del coste de la app a 1080p (correlación, no prueba causal): 61 % la carga dibuja más lento; 39 % espera a otro trabajo en el motor 3D. Siguiente: separar etapas.

## 2026-11-29 — Sincronización de audio y video (ADR-042)

- Herramienta nueva: la carga emite clics fechados y `tools/compare/avsync.py` los sitúa en los clips.
- Repetida con el PC desbloqueado, 8 grabaciones de la app y 8 de OBS con silencios: **sin diferencia medible de desfase** (OBS − app −1,8 ms [−6,7, +3,1]). Sonido por detrás de la imagen, frente al reloj de salida: app +23 ms de media (14 a 30).
- Entre grabaciones cambia ≈16 ms en la app (≈18 en OBS). Los 2 clips de una grabación difieren 0,2 ms de mediana en la app y 7,5 en OBS. Tras un silencio, saltos de ≤3,1 ms sin acumularse. **La app no cambia.**
- Una primera tanda se anuló (pantalla bloqueada); el banco ahora lo marca como error. El codificador AAC no retrasa el sonido y el MP4 conserva su inicio.
- **Sin determinar:** el desfase de lo que se oye (los relojes de Windows discrepan 27–47 ms) y la causa de la variación entre grabaciones. **Sin probar:** micrófono, cambio de dispositivo, grabaciones largas.

## 2026-11-29 — Ajustes del codificador (ADR-041)

- Probados sobre los mismos fotogramas originales: control de tasa, búfer, referencias, latencia, calidad frente a velocidad, perfil High y claves cada 2 s.
- **No se cambia nada.** El único salto grande (nivel alto de calidad, con ruido) empeora la escena parecida a un juego a 4 y 6 Mbps; con 16 Mbps no cambia el VMAF. Su coste en el juego no se midió.

## 2026-11-29 — Calidad de imagen frente a OBS (ADR-040)

- Medidor contra un original sin pérdidas, fotograma a fotograma (`tools/compare/quality.py`), con comprobación propia; escena nueva parecida a un juego.
- Escena de juego desde 6 Mbps: VMAF muy parecido al de OBS; PSNR de luminancia igual o algo menor. A 4 Mbps OBS queda por delante en VMAF medio (salvo QSV ligero; en el peor 1 % la app supera a tres de sus cuatro ajustes). Con ruido, OBS es mejor en PSNR, y en VMAF a 6 Mbps.
- **Color:** la pérdida publicada primero era un sesgo del medidor; medido a resolución completa, en la escena de juego queda a ±0,5 dB de OBS. El procesador de vídeo reduce el color sin filtrar; filtrarlo no mejora de forma consistente y no se cambió.
- **Corregido:** los clips declaran ahora su color (BT.709, rango limitado) en el MP4.
- **Sin comparar:** juegos reales, otras GPU, HEVC/AV1 y visionado a ciegas.

## 2026-11-28 — Comparación con OBS (ADR-039)

- El banco mide otra grabadora (condición E) con la misma carga, contadores y validador. OBS se usa desde una copia portátil aislada.
- OBS 32.1.0 en cuatro configuraciones, carga en la Intel, 5 parejas por escenario. Coste sin límite de fps:
  - **Todo en la Intel** (la GPU de la app): app 11,2–13,5 %; OBS 34,4 % (por defecto) y 25,1 % (ligero).
  - **OBS en la NVIDIA:** app 11,2 %; OBS 15,0 % (por defecto) y 11,5 % (ligero, **sin diferencia medible**).
- En las cuatro, OBS repitió de media un 6–12 % de los cuadros de sus clips (la app: 1 cuadro en 80 clips) y el juego tuvo peor 1 % low sin límite de fps. A 60 fps fijos el 1 % low es parecido.
- **Sin comparar:** calidad de imagen, juegos reales, otras GPU, OBS 33, captura de juego y OBS como administrador.
- Corregido en el banco: el segundo clip se guarda antes de cerrar la carga, y el controlador ya no impone a QSV la latencia `ultra-low`.

## 2026-11-28 — Sin copia intermedia (ADR-038)

- La app lee directamente el cuadro de Windows en lugar de copiarlo. Con la gráfica al límite, grabar cuesta un 13,5 % de fps en vez de un 17,1 %; el 1 % low de la carga mejora y las codificaciones lentas con la GPU saturada pasan de decenas por prueba a ninguna. La memoria de video no cambia.
- **Pendiente:** en una tanda (composición a 165 Hz) faltaron cuadros de la carga (0,6 %); no se reprodujo. Probado solo en la Intel; sin AMD ni NVIDIA.
- **Verificado:** `scripts/check.ps1` completo en verde.

## 2026-11-28 — Cargas parecidas a juegos y coste de grabar (ADR-037)

- Cinco perfiles con fases que cambian (competitivo, moderno, aaa, mundo-abierto, saturacion). Los repetidos de los clips coinciden con lo que obliga la fuente en 25 de 26 fases (una con unos 2,7 puntos sin explicar).
- **Problema principal:** con la gráfica integrada al límite, grabar quita entre un 10 % y un 20 % de fps. No es la prioridad de GPU ni el codificador; se parece a la suma de captura, copia intermedia y conversión de color. Siguiente paso: quitar la copia intermedia (sin probar).

## 2026-11-28 — Cursor y cambios pequeños (ADR-036)

- Causa de la mayor parte de los repetidos, reproducida sin la app: mover el cursor (u otros cambios pequeños del escritorio) hace que Windows entregue otra vez la misma imagen, y esas entregas quitaban turnos a los cuadros nuevos.
- Corregido con `DirtyRegions` (Windows 11 24H2+). Pantalla completa con cursor en movimiento: antes hasta 50 % de repetidos, ahora como mucho 0,7 %. Matriz de 30 a 180 fps y sin límite sin repetidos evitables.
- Coste frente a la versión anterior: −0,9 % de fps sin límite; sin diferencia clara con la GPU saturada. Unos 2,5 puntos más de 3D al grabar la pantalla con el cursor en movimiento.
- Herramientas nuevas: sonda de captura independiente, cursor reproducible, registro por cuadro de la carga y escenarios de cursor y cadencias.
- Un turno sin imagen nueva se repite tras un intervalo completo: a 60 fps quita los repetidos que quedaban (0,4–0,7 % → 0 %). Elegir el cuadro más cercano a cada turno se simuló y se descartó.
- Windows compone la captura a 180 o a 165 Hz (la pantalla integrada) y cambia solo.
- **Sin reproducir:** los cortes de 100–170 ms. **No disponible entonces:** PresentMon y WPR (elevación cancelada; PresentMon desde ADR-043).
- **Pendiente:** perfiles de estrés y duración, audio y sincronía, comparación con OBS y otros, y otras pantallas y GPUs.

**Verificado:** `scripts/check.ps1` completo en verde (408 pruebas, 4 ignoradas; las 2 de atajos ahora eligen combinaciones libres). `dotnet test` 49 de 49.

## 2026-11-28 — Banco de pruebas y cuadros repetidos (ADR-035)

- Banco repetible (`scripts/bench.ps1`, [benchmarks/README.md](../benchmarks/README.md)): carga gráfica propia, motor aislado, comparación pareada entre versiones y validación de cada clip, contando cuadros repetidos y perdidos con un marcador en la imagen.
- Hallazgo: con la pantalla a 180 Hz, un 12–14 % de los cuadros del clip salían repetidos aunque el motor informaba 60 fps sin huecos.
- Corregidos el margen del regulador y el límite de captura. La captura copia solo lo que codifica y pide a Windows todas las composiciones solo cuando la fuente va cerca de los fps pedidos. Sin pérdida relevante de FPS frente a la versión anterior (−0,3 % sin límite; igual con la GPU saturada). Cifras y diseños descartados en el ADR.
- **Sin confirmar:** con el cursor sobre la zona capturada hubo muchos repetidos en las dos versiones en una tanda y no en la siguiente.
- **Sin explicar:** cortes de captura de 100–170 ms, cada ~10 s en una traza, en la parte final de la sesión y en las dos versiones.
- Solo probado en una laptop (i9-14900HX, Intel UHD + RTX 4070). Sin juegos reales, sin audio, sin AMD y sin pantallas de 60, 120 o 144 Hz.

**Verificado:** fmt, Clippy (también sin `unwrap` en producción) y tamaños en verde; `cargo test --workspace --no-fail-fast` 403 pasan, 4 ignorados, fallan los 2 de atajos de siempre. `bench.ps1 -Profile Smoke` completo. No se ejecutó `dotnet test` (no cambió C#).

## 2026-11-28 — Selector visual y menús sin tecnicismos (ADR-034)

- Qué grabar se elige con miniaturas en vivo (Juegos y apps / Pantallas), con sonido y calidad abajo.
- Inicio muestra lo que se graba, el atajo como teclas y la memoria en segundos. Ajustes se divide en pestañas, con calidad y formato como tarjetas.
- Textos sin «motor», «búfer», «bitrate» ni nombres de encoder fuera de «Información técnica».
- Corregido: la resolución de los monitores llegaba escalada (1536×960 en vez de 1920×1200).
- Por defecto se graba la pantalla principal de Windows (`primary`) y se sigue si cambia; la elección del usuario queda fija. Probado con configuración nueva; **no** se probó cambiando la principal en Windows.

**Verificado:** `cargo test --workspace` 384 pasan, 4 ignorados; fallan los 2 de atajos de siempre y `mic_scale_real` en paralelo (falla igual en el commit anterior y pasa en serie). fmt, Clippy y tamaños en verde. `dotnet test` 49 de 49. App AOT recorrida en el equipo de desarrollo e instalador generado.

**Sin verificar:** tema claro, otras escalas, un juego a pantalla completa exclusiva.

## 2026-11-27 — Detección por PC (ADR-033)

- El motor mide en un proceso aparte qué códecs funcionan en cada PC y a qué velocidad. Si un driver cierra ese proceso, excluye la ruta y sigue. El resultado se guarda hasta que cambien los drivers, Windows o la app.
- Ajustes ofrece los códecs medidos, marca los lentos con sus FPS y muestra "comprobando…" mientras mide.
- `--diagnose-encoders` añade la versión de cada driver, lo que declara Direct3D 12 y `MF_VIDEO_MAX_MB_PER_SEC`.
- Prioridad de GPU `HIGH` en la captura. Con carga sintética no se observó diferencia: falta medirla con un juego.
- Sin reglas por tarjeta o fabricante en la liberación de encoders.

**Verificado** en la laptop híbrida: `cargo test --workspace`, 381 pasan, 4 ignorados y fallan los 2 de atajos de siempre; pruebas de hardware en release con fallos inyectados; `dotnet test` 45 de 45; sondeo real y cierre inyectado de principio a fin.

**Sin verificar:** AMD, Intel Arc, Core Ultra, escritorio NVIDIA con este cambio y un juego real.

## 2026-11-27 — Codificación por adaptador (ADR-031) y puerta de calidad (ADR-032)

**Encoder (ADR-031)**
- Escalera por el adaptador de captura: texturas D3D11, NV12 en RAM y, solo con permiso, software. Cada ruta pasa una prueba de arranque antes de usarse.
- Corregidos: MFT DX12 y de software listados como hardware; fallback en RAM sobre una instancia envenenada (en un dispositivo NVIDIA acababa en DX12 y AV1 fallaba); `SET_D3D_MANAGER` sin comprobar `MF_SA_D3D11_AWARE`; texturas recicladas contando paquetes (ahora `IMFTrackedSample`); `IMFShutdown` sin llamar; replay reetiquetado al cambiar de descripción de códec.
- **Cierre del proceso** al liberar encoders (también en el código anterior): corregido con una espera de 25 ms antes de liberar cualquier MFT de hardware.
- Control de tasa explícito (VBR con pico limitado), aviso cuando el encoder no sostiene los FPS y `--diagnose-encoders`.
- `scripts/benchmark.ps1` no podía arrancar el motor: `--pipe` sin `\\.\pipe\`.

**Calidad (ADR-032)**
- Lints de calidad como errores, límites de tamaño de archivo y analizadores de C#. Divididos los 12 archivos que superaban el límite.

**Verificado en la laptop híbrida (i9-14900HX, Intel UHD + RTX 4070 Laptop)**
- `cargo test --workspace`: 367 pasan, 4 ignorados y fallan 2 de atajos que ya fallaban porque otra aplicación tiene la combinación. fmt, Clippy (incluido `unwrap` en producción) y tamaños, en verde. `dotnet test`: 44 de 44. `build-installer.ps1` termina bien (0.2.0 en una carpeta temporal).
- Pipeline real, fallos de GPU inyectados, HEVC, audio y escalado en release. Ajustes en el dashboard AOT contra un motor simulado.
- CPU del motor a 1920×1200@60: 15,9 % de un núcleo, frente a 14,6 % antes (10 pares de corridas; detalle en ADR-031).
- AV1 en la Intel UHD no llega a tiempo real (33 FPS a 1080p).

**Sin verificar:** AMD, escritorio NVIDIA e Intel Arc con la escalera nueva; un juego real con PresentMon; modo dGPU (MUX) con el motor completo; batería, suspensión y sesiones largas; la CI en GitHub.

## 2026-11-27 — WinUI 3 como único dashboard y rendimiento en Intel

**Interfaz y entrega (ADR-029)**
- Queda solo `apps/otomachi-winui`. Se eliminaron el dashboard anterior y sus scripts, junto con todas las migraciones y compatibilidades con nombres y formatos antiguos (la app aún no es pública). La firma del `.clip` pasa a `OTOMCLIP` y la configuración solo acepta los nombres actuales.
- Actualizaciones con Velopack sobre GitHub Releases, instaladas solo a petición.
- Corregido: Ajustes ofrecía replays de 2 y 5 min que el motor rechaza.
- Corregido: al desinstalar, la app abierta en la bandeja no se cerraba y quedaba la carpeta a medias.
- CI: nuevo trabajo `winui` (motor, pruebas de C# e instalador). Sin ejecutar aún en GitHub.

**Motor (ADR-030)**
- Escritorio normal: de 46-50 fps a 60. WGC entrega los frames antes de su marca de tiempo y la repetición por reloj llegaba tarde; ahora los huecos se rellenan según las marcas de tiempo, solo si el encoder tiene margen.
- El relleno de ceros del control de tasa constante (84 % de un `.clip`) ya no llega al buffer ni al disco. RAM en la prueba de 2 min: 346 → 242 MB.

**Tests**
- Tests de encoder en paralelo: se cerraban en 11 de 20 corridas dentro del driver de Intel (también antes de estos cambios). Ahora los de Media Foundation corren de uno en uno: 9 de 9.
- `gpu_fallback_real` esperaba 4 s fijos y fallaba 18 de 20 veces en debug en la Intel; ahora espera a tener lo que comprueba (15 de 15).

**Verificado en la laptop Intel**
- `scripts/check.ps1`: 354 tests, 0 fallos, 4 ignorados. `dotnet test`: 41 de 41.
- Instalar, actualizar 0.2.0 → 0.2.1 desde un feed local y desinstalar con la app en la bandeja.
- Motor a 1920×1200 y 60 fps (Quick Sync H.264): `flip_source irregular`, segundo minuto 60,0 fps y 0 huecos, 19,6 % de un núcleo. Estrés: 200 consultas de encoders con 20 cambios de códec y resolución grabando, sin cierres.
- App (sin el motor): 66 MB de working set privado, 91 MB privados, 0,03 s de CPU cada 20 s en la bandeja.

**Sin verificar**
- Un juego real (`benchmark.ps1` con PresentMon, como administrador), batería, sesiones largas, rendimiento sostenido con HEVC/AV1, 120 fps en la Intel.
- AMD, y NVIDIA con los cambios de ADR-030.
- En release en la Intel, el respaldo a CPU al arrancar deja huecos de 3-5 frames; el límite del test (2) se calibró en el escritorio NVIDIA.

## Historial anterior

Las decisiones y mediciones de cada hito están en `docs/adr/` (007-028) y en el historial de git.

## Deuda conocida

- Cada clip escribe `.mp4` y `.clip`, de tamaño parecido.
- `EvictionPolicy::Age` deja huecos (`None`) que `get()` no contempla; el motor no la usa.
- El `.mp4` no escribe B-frames (`ctts`) ni faststart.
- Audio: sin audio por proceso; sin reconexión si el dispositivo desaparece.
- `otomachi-ui-components`, `otomachi-performance` y `otomachi-test-support` no los usa ningún otro crate.
- El mensaje IPC `Reconfigure` no lo usa el dashboard (usa `UpdateSettings`); retirarlo cambia el contrato.

## Contratos

- `EngineState::as_str()` y sus transiciones (`Capturing → Ready` incluida).
- Serialización de `MessageType` y framing `[u32 BE][JSON]`.
- `ReplayBuffer::append()` y `snapshot()`; traits `Capture` / `Encoder` / `Muxer`.
- `ClipMetadata` y el esquema de `clips.db`.

## Próxima acción

0. Medir con un juego real; seguir reduciendo el coste con la GPU al límite (conversión de color y captura); probar micrófono, cambios de dispositivo de audio y grabaciones largas (ADR-042).
1. Reunir informes de `--diagnose-encoders` del grupo (sobre todo AMD) y medir un juego real con `benchmark.ps1` ([ADR-031](adr/031-hardware-encoding-by-adapter.md), matriz de validación).
2. Repasar `winui-verificacion.md` y publicar el primer release.
3. Decidir si el `.clip` se sigue escribiendo junto al `.mp4`.
