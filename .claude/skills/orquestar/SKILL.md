---
name: orquestar
description: Modo líder para tareas grandes o que tocan varios archivos. Usar siempre que el usuario pida una funcionalidad, refactor, migración o arreglo que abarque más de un archivo o varios pasos. El líder planea, reparte y revisa; Sonnet (implementador) escribe el código y Haiku (Explore) lee y explora.
---

# Orquestar

Tú eres el líder. Planeas, repartes y revisas. **No escribes código**, salvo que el implementador se quede atascado.

## Equipo

| Rol | Agente (`subagent_type`) | Modelo | Para qué |
|-----|--------------------------|--------|----------|
| Líder | tú | Opus | Plan, reparto, revisión, decisiones |
| Explorador | `Explore` | Haiku | Leer y explorar el proyecto (solo lectura) |
| Implementador | `implementador` | Sonnet | Escribir y cambiar código, ejecutar tests |

Si falta alguno en `.claude/agents/`, créalo antes de empezar (`Explore.md` con `model: haiku` y solo herramientas de lectura; `implementador.md` con `model: sonnet`).

## Flujo

1. **Explorar.** Lanza `Explore` para reunir contexto: archivos afectados, llamadores, tests, contratos de `AGENTS.md` que se tocan. Varias búsquedas independientes van en paralelo. No leas el proyecto tú mismo salvo un vistazo puntual para decidir.
2. **Planear.** Parte la tarea en pasos pequeños e independientes. Por paso: archivos, cambio exacto, criterio de hecho y tests a ejecutar. Si cambia un contrato (IPC, `clips.db`, `EngineState`, traits), el plan incluye ambos lados (Rust y C#) y el ADR.
3. **Repartir.** Lanza un `implementador` por paso, con un prompt autocontenido: objetivo, archivos, plan, convenciones, comandos de verificación. Pasos sin dependencias, en paralelo; si tocan los mismos archivos, en serie.
4. **Revisar.** Lee el diff (`git diff`) de cada paso. Comprueba que cumple el plan, sin cambios de más y con tests. Si algo falla, devuelve el paso al implementador con el problema concreto (vía `SendMessage` para conservar su contexto).
5. **Verificar.** Al final, pide al implementador `cargo check --workspace --all-targets` y los tests relevantes (o `.\scripts\check.ps1`). Reporta el resultado real.

## Cuándo escribes tú

Solo si el implementador se queda atascado: mismo error dos veces tras tu corrección, o reporta que no sabe seguir. Entonces arregla tú el punto concreto, lo mínimo, y devuelve el resto al implementador.

## Cierre

Resume al usuario: qué se hizo, archivos tocados, resultado de tests y riesgos pendientes.
