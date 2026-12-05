# ADR-057 — Evidencia y puertas de regresión

**Fecha** 2026-12-03. **Estado** Instrumentación y procedimientos disponibles. Cualificación prolongada pendiente.

## Contexto y decisión

Una lectura del Administrador de tareas no permite atribuir crecimiento. Se usan contadores de proceso, datos del replay, presupuesto gráfico, pruebas de contenido y trazas dirigidas. El motor registra series de recursos cada 30 s en su log rotativo del ADR-050. Las trazas por cuadro se habilitan solo en diagnóstico. El dashboard exporta su ZIP local a petición.

El banco del ADR-035 mide PresentMon, latencia de guardado, pacing y decodifica los clips sintéticos. El monitor externo complementa ese banco en partidas reales con procesos identificados por PID y arranque. El gate calcula mediana, P95, P99, pico, delta y pendiente después del warm-up. Sus presupuestos y muestras mínimas proceden de una línea base comparable. Guarda las horas observadas acumuladas y la duración continua máxima por separado.

## Alternativas e invariantes

- Se mantienen el allocator, MSRV declarada, dependencias estables, Native AOT y configuración normal de release. Se permiten experimentos de compilación aislados. Se exige evidencia de coste y clips correctos antes de sustituir el perfil habitual.
- Los dumps, ETL y muestras con datos identificables permanecen locales y fuera de Git. Herramientas invasivas se reservan para un escenario de diagnóstico autorizado. Las series normales usan contadores acotados.
- Una corrupción o fuga reproducible bloquea distribución. Una pendiente es una señal para investigar; el informe conserva condiciones y métricas para atribuirla.

## Aceptación y cualificación

Las pruebas breves incluyen uno o más casos positivos de crecimiento en el harness. Las sesiones de **1, 8, 24 y 72 horas** se completarán progresivamente en partidas reales. Se registran horas observadas acumuladas y horas continuas como resultados separados. Las combinaciones y duraciones pendientes quedan en [la matriz](../testing/production-reliability.md). [WPT](https://learn.microsoft.com/en-us/windows-hardware/test/wpt/) · [Profiling Rust](https://nnethercote.github.io/perf-book/profiling.html) · [PresentMon](https://github.com/GameTechDev/PresentMon) · [Diagnóstico Native AOT](https://learn.microsoft.com/en-us/dotnet/core/deploying/native-aot/diagnostics)
