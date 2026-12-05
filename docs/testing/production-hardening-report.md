# Informe de ingeniería — endurecimiento de Otomachi Clips

**Fecha de referencia** 3 de diciembre de 2026. **Alcance** motor Rust, dashboard WinUI 3 y herramientas de verificación de Windows. Se preservó el trabajo local de la intervención anterior.

## Estado inicial y causas raíz verificadas

La referencia fue un binario Release generado del árbol local que ya traía la primera optimización de RAM, sobre el commit `c7399e0` con cambios locales. SHA-256 del motor base `103EAB7282C9BDD82B0DF47DA73D64A2D43A9D6D157C25059936459A06D83582`. Los datos históricos de 106/156 MiB activos, 45/16 MiB pausado, 71/60 MiB en bandeja y 239 MiB privados al final de otro replay de 60 s no se reutilizaron como mediciones de esta intervención.

| Hallazgo | Evidencia | Corrección |
| --- | --- | --- |
| El arranque borraba temporales ajenos | `third-party.part` desapareció en una biblioteca vacía del ejecutable base. | Temporales exclusivos por intento, eliminación ligada a propiedad y publicación sin reemplazo. El test conserva temporales, clips y el ganador de una colisión. |
| Una escritura bloqueaba captura y estado | Una transacción SQLite impidió que el motor base respondiera `GetEngineStatus` durante 750 ms de bloqueo deliberado. | Un exportador en curso, con referencias Arc sin copia del payload. El candidato respondió `Saving`, mantuvo `is_recording=true`, aumentó la ocupación del replay y guardó el clip al liberar SQLite. |
| WIC desbalanceaba referencias de COM | La ruta de JPEG invocaba `CoInitializeEx` en cada foto, incluso con `S_FALSE`, y carecía de cierre. | Guard RAII de la misma llamada. Prueba de cuatro JPEG seguida de inicialización STA en el mismo hilo. |
| Parte del trabajo podía sobrevivir a su vista o cliente | El preview oculto conservaba imagen y timer; la E/S de IPC, los eventos de hotkey y los JPEG no tenían un mismo límite de trabajo de principio a fin. | Captura y JPEG retenidos por un mismo permiso, cancelación en WinUI, devolución de conexiones con plazo e inventario de las colas. |

## Consumo por estado y multimedia

Equipo Windows build 26200, i9-14900HX, 31,6 GiB, NVIDIA RTX 4070 Laptop (32.0.16.1062), Intel UHD (32.0.101.6790), corriente AC, perfil Balanced. En el escritorio 2560×1440 a 60 fps, H.264 y 16 Mbit/s configurados, sin audio ni archivos guardados.

| Estado | Base residente / privada | Candidato residente / privada |
| --- | ---: | ---: |
| Arranque del engine pausado | 30,35 / 23,88 MiB | 30,21 / 22,64 MiB |
| Replay 60 s, muestra a los 60 s | 131,15 / 175,86 MiB | 153,79 / 202,94 MiB |
| Replay 60 s, muestra a los 90 s | 133,87 / 183,89 MiB | 158,42 / 207,61 MiB |
| App Native AOT recién arrancada en bandeja | 71,1 / 60,5 MiB | 71,0 / 61,3 MiB |

La comparación de escritorio mantiene configuración y resolución. El contenido durante las dos tandas era variable. No permite atribuir la diferencia de memoria activa a las asignaciones del código. La línea base de ciclos cortos midió 43,4–44,5 MiB residentes y 14,8–16,9 MiB privados al expirar el replay.

En una corrida de diagnóstico del candidato, al llenarse el replay de 60 s en la RTX 4070, el anillo contabilizó 45,19 MiB estimados para video y el proceso registró 198,95 MiB privados. DXGI registró 130,55 MiB de uso local y 36,52 MiB de uso no local. Son contadores con ámbitos distintos y no se suman. Los bytes privados incluyen asignaciones fuera del anillo cuya atribución necesita un perfil del proceso. A los 75 s el proceso llegó a 208,31 MiB privados, por lo que la tanda todavía no acredita una meseta.

En la pantalla interna se comprobó Intel Quick Sync H.264 por hardware a 1920×1200 y 60 FPS. Un replay de 5 s se llenó, WGC reportó el cierre al pausar y la memoria privada del proceso pasó de 224,43 a 22,71 MiB. La prueba incluye el arranque del sondeo de codificadores y no se usa para comparar Intel con NVIDIA. La ejecución Debug habilitó la opción de diagnóstico, pero no se recogió la salida de un depurador para contar objetos Direct3D vivos.

## Pacing, memoria en la carga y tiempos de guardado

El escenario pareado C/D alternó el motor base y el candidato tres veces, con la misma carga sintética de 1920×1080 a 60 FPS y 12 s de ventana medida. Se registró lo siguiente:

| Mediana de las tres tandas | Base | Candidato |
| --- | ---: | ---: |
| FPS de la carga | 60,00 | 60,00 |
| P95 del intervalo entre Present (ms) | 17,04 | 17,11 |
| P99 (ms) | 17,40 | 17,49 |
| P99,9 (ms) | 17,89 | 18,70 |
| CPU del motor (% de un núcleo) | 8,38 | 7,24 |
| Working set máximo (MiB) | 121,14 | 124,29 |
| Memoria privada máxima (MiB) | 154,67 | 165,42 |
| Guardado (ms) | 81,10 | 82,02 |

La cola P99,9 empeoró en esta carga y requiere repetir con sesiones más largas. Los tres pares dejan incertidumbre sobre el cambio de memoria privada máxima. La latencia normal de guardado quedó cerca de la base y el candidato siguió capturando durante la espera de SQLite. El resultado no demuestra una reducción general de RAM ni un impacto equivalente en un juego.

El banco validó 12 clips pareados. El smoke sintético A/B/D completó dos clips por build. En el candidato, FFprobe verificó H.264, 1920×1080, 60/1 y 7,133 s, y ambos clips se decodificaron con FFmpeg `-xerror`. Las pruebas de integración verificaron AAC en MP4, sincronización, escala a 720p y fallback. El smoke no registra audio del escritorio.

PresentMon perdió el acceso a la sesión ETW con el token disponible. WPR reconoció los perfiles, pero Windows bloqueó `GeneralProfile` con `0xc5585011`. No se modificaron privilegios del sistema. Los números de pacing corresponden al contador de Present del banco.

## Arquitectura, herramientas y entrega

- Las decisiones quedan en [ADR-055](../adr/055-replay-ownership-and-safe-export.md), [ADR-056](../adr/056-windows-resource-lifetime.md) y [ADR-057](../adr/057-reliability-evidence-and-gates.md). [Inventario por recurso](resource-ownership.md) · [Matriz y comandos](production-reliability.md)
- Cambios de producto en `apps/otomachi-engine/src/{artifact,diagnostics,hotkey,power,previews,server,service,thumbnail}`, captura DXGI/WGC en `crates/otomachi-capture-win`, anillo en `crates/otomachi-replay`, framing de `crates/otomachi-ipc` y almacenamiento SQLite en `crates/otomachi-storage`. En WinUI se ajustaron la ventana, el monitor, preview, cachés, presión y ZIP de diagnóstico. El banco, los scripts y `tools/compare` aportan reproducibilidad. `AGENTS.md` referencia las invariantes nuevas.
- Reutilizados WPR/WPA, Application Verifier, PresentMon 2.6.0, FFmpeg/FFprobe 9.1 y Clippy. Instalados bajo `target/tools/diagnostics`: Handle 5.0, Process Explorer 17.21, VMMap 3.4 y los cuatro diagnósticos Microsoft .NET 10.0.750501. No hubo instalación global. `tempfile` ya estaba en Cargo.lock; ahora usa su publicación sin reemplazo en producción.
- El perfil estándar generó un motor de 5.602.304 bytes. El perfil experimental ThinLTO, una unidad de codegen y símbolos nivel 1 lo dejó en 5.357.056 bytes (PDB 17.690.624 bytes, compilación aislada 92,72 s). En una pareja breve ambos produjeron 60 FPS y los cuatro clips pasaron. El p99 fue 17,24 frente a 17,32 ms, la memoria privada máxima 162,86 frente a 180,68 MiB y el guardado 54,07 frente a 59,61 ms. Se conserva el perfil estándar con PDB.
- Verificación completada de `cargo check --workspace --all-targets`, gate de formato/Clippy/tamaño, 475 pruebas Rust aprobadas con cuatro benchmarks ignorados, 97 pruebas C# y tres pruebas del gate de memoria. El fixture de memoria privada mantuvo 0 MiB de cambio al soltar los bloques y detectó 10,93 MiB de incremento al retenerlos. El observador local registró y analizó un minuto de muestras.
- La compilación final Native AOT y Velopack dejaron un portable y un instalador sin firma en `target/production-package`. SHA-256 del portable `65B20487D57D3C284876AACB9E286C34B33C721BCB8F4C4DF39512DFD7672296`. El hash del motor dentro del ZIP coincide con `target/release/otomachi-engine.exe`. Los PDB están en las salidas locales. La publicación usó `NuGetAudit=false` localmente por falta de acceso al servicio de avisos de NuGet. La configuración del repositorio conserva el comportamiento habitual de auditoría.
- Investigación técnica con fuentes oficiales y fecha de corte indicada. [Referencias de Rust, Windows, WinUI y multimedia](../research/production-performance-2026-12-03.md)

## Riesgos y cualificación restante

La captura puede crecer mientras se llena el replay. Una ventana ya compartida retiene paquetes expulsados hasta que el guardado termina. La instrumentación permite atribuir ese solapamiento y distingue GPU de la memoria del proceso. Queda pendiente atribuir diferencias de RAM bajo la misma escena de juego, medir energía, verificar suspensión y presión de memoria en el equipo físico, probar recuperación ante cambios de dispositivo de audio y pantalla, y ampliar la matriz a AMD y otros equipos. Las sesiones reales continuas de 1/8/24/72 horas y la observación de asignaciones tras alcanzarse una meseta siguen pendientes de cualificación de producción.

## Seguimiento de la memoria temporal de imágenes

La ruta de miniaturas copiaba la textura completa a un vector BGRA cada dos segundos y lo liberaba tras reducir la imagen. Las vistas previas de otras fuentes hacían esa misma copia al recibir un cuadro. Ambas rutas muestrean ahora directamente las filas de la textura de lectura mientras está mapeada. Se conserva el filtro de 3×3, el tamaño de 320 píxeles para clips y 480 para otras vistas previas, y la ruta de cuadros completos para el encoder por software. Se elimina un vector temporal de 14,06 MiB a 1440p o 31,64 MiB a 4K por operación. La textura de lectura de Direct3D sigue siendo necesaria. Una prueba WARP verificó dos mapeos consecutivos y otra comprobó la igualdad de los píxeles con y sin relleno de filas. [Map de Direct3D](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-map) · [Unmap de Direct3D](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-unmap)

Dos pares C/D a 1080p60 compararon con el portable de la primera intervención. Para cada tanda, se tomó la mediana de los máximos por segundo de la etapa de miniaturas, omitiendo intervalos con coste de hasta 0,10 ms. Las medianas de las tandas fueron 8,89–9,20 ms antes y 4,28–4,35 ms después. La mediana del pico residente pasó de 125,90 a 121,43 MiB y la del pico privado de 155,38 a 153,76 MiB. Se mantuvieron 60 FPS. El P99 pasó de 17,23 a 17,37 ms y el P99,9 de 18,54 a 19,12 ms. Los ocho clips del banco pasaron. Un par registró un cuadro repetido. Dos pares son insuficientes para concluir una mejora general de memoria o estabilidad de cola en juegos.

El motor simulado anterior terminó con código 82 al cabo de 32 s. Su monitor de GPU confundió la ausencia de cuadros reales con una avería y cerró el IPC. El modo simulado ahora omite ese monitor. El candidato completó 120 s con replay de 10 s, mantuvo 174 handles en cada muestra y osciló de 3,11 a 3,52 MiB privados tras alcanzar su ocupación estable. Otros cuatro ciclos simularon arranque, guardado y pausa, con 2,75 a 3,03 MiB privados al pausar. Este escenario cubre paquetes y lifecycle del servicio. La cadencia del fixture es 30 Hz, por lo que la ocupación por plazas ronda el 51 % aunque ya se esté renovando toda la ventana temporal.

Dentro del sandbox, WGC devolvió `0x80070005` y tres pruebas de hotkeys recibieron acceso denegado. Fuera del sandbox, la ventana sintética de control entregó 300 cuadros en 4,98 s sin entregar ninguno fuera de orden. El error de `IsSupported` ahora se registra con su HRESULT para distinguirlo de una plataforma que devuelve `false`.

La prueba de reconfiguración con una ventana minimizada ahora envía el cambio al hilo de la ventana de prueba y verifica el estado devuelto por Windows antes de comprobar la recuperación. Así la prueba requiere que se hayan producido minimización y restauración físicas. [ShowWindowAsync](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-showwindowasync)

Una versión intermedia terminó con `0xc0000005` al encadenar en un proceso los tres fallos de GPU inyectados. Los casos ejecutados en procesos separados sí pasaron. Se recuperaron la secuencia anterior de inicialización de WGC y la preparación de la copia completa antes de mapear. El candidato revisado y el binario anterior pasaron dos tandas alternadas de los tres casos en serie. Estas pruebas ejercitan el cambio de ruta, la continuidad del replay y la decodificación del clip resultante.

La prueba de resistencia fuera del sandbox grabó 180,30 s de una ventana sintética 1920×1080 a 60 FPS y 16 Mbit/s en la RTX 4070, sin audio de escritorio. Desde los 60 s hasta el final, en 25 muestras cada 5 s, la memoria privada pasó de 260,5 a 264,3 MiB y la residente de 224,3 a 228,2 MiB. Hubo entre 606 y 616 handles. El anillo mantuvo 3.600 paquetes de video y alrededor de 114 MiB de asignaciones estimadas. Se guardaron y validaron tres clips de 59,63 s y tres miniaturas de 320×180. Los archivos se guardaron en 270–305 ms. El incremento residual queda pendiente de atribución mediante una sesión larga. [Procedimiento de repetición](production-reliability.md)

En la revisión final pasaron el chequeo del workspace y el gate de formato, Clippy, tamaño y pruebas. Se ejecutaron en serie 477 pruebas Rust, con cuatro benchmarks ignorados. También pasaron las 97 pruebas C#.

El portable actualizado quedó en `target/retention-followup/20261203-232634/package-final`, sin firma, con SHA-256 `147EAF3B6D02B33E2F3ADA237FD2AA2B581466B75B7BC37D6740142C1BE5E9FD`. Los hashes de ambos ejecutables del motor dentro del ZIP coinciden con los de Release.
