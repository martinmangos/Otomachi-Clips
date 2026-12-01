# ADR-052: cambiar ajustes con el programa ausente, y el selector vacío

- **Fecha:** 2026-11-30
- **Estado:** Corregido. Los dos fallos aparecieron en uso real, se reprodujeron y se comprobaron en una laptop.
- **Relación:** amplía la espera de [ADR-020](020-capture-recovery.md) a los cambios de ajustes; corrige el selector de [ADR-034](034-visual-source-picker-and-plain-language.md); sale de [ADR-051](051-which-window-and-how-large.md).

## No se podía cambiar la calidad

Con un programa elegido y sin ninguna ventana a la vista (cerrado o minimizado), elegir «Ligera» fallaba con «device lost or access lost: no visible window for process explorer.exe». Cambiar FPS, calidad, formato, tamaño o sonido reinicia la captura; el reinicio busca antes la ventana, y sin ella **se rechazaba el ajuste entero**. El selector manda primero los ajustes y después la fuente, así que tampoco dejaba cambiar de fuente cambiando a la vez la calidad. Un juego que se minimiza al abrir la app caería en lo mismo. Que el Explorador dejara de caer en el escritorio (ADR-051) hizo más fácil verlo, pero el fallo valía para cualquier programa.

**Decisión.** Si el reinicio falla porque la fuente es un `process:` sin ventana, no es un ajuste malo: se guarda, se detiene la captura que tenía los ajustes anteriores y se espera como cuando el programa se cierra. Si ya se estaba esperando, la misma espera usa los ajustes nuevos. Con la grabación apagada, al volver el programa sigue apagada. **Cualquier otro fallo sigue sin cambiar nada** (ADR-022).

Consecuencia: al minimizar y cambiar un ajuste se pierde lo que había en memoria, igual que en cualquier reinicio con otros ajustes de video.

Un programa puede estar ausente horas: tras los 5 primeros intentos, el aviso del registro se escribe uno de cada 150 (unos 5 minutos).

## El selector salía vacío a veces

El diálogo pide la lista de ventanas y, mientras llega, puede marcar solo la primera pestaña. En ese momento la cuadrícula recibía la lista **todavía vacía**, que no avisa de lo que se le añade después; al llegar las tarjetas, marcar la misma pestaña no hacía nada. Quedaba vacío incluso «Juego automático», que no depende de la lista.

**Decisión.** Las pestañas no se dibujan hasta que todas las tarjetas están en sus listas, y entonces se dibujan aunque la pestaña ya estuviera marcada. Mientras tanto hay un indicador de carga y «Grabar esto» está desactivado.

## Mensajes

Los dos errores que la persona puede resolver se dicen en español llano (`ErrorText`): la ventana ausente (en Inicio, como aviso y no como error: empieza solo) y que no haya codificador que sirva. El resto pasa tal cual y sigue pendiente. El registro conserva el texto del motor.

## Guardar justo después de cambiar de fuente

Al cambiar lo que se graba la memoria empieza de cero. Guardar un segundo después fallaba con «replay buffer is empty», en inglés, y el aviso seguía en Inicio con la grabación ya en marcha. «Guardar clip» se activa solo cuando hay video en memoria; el atajo y la bandeja, que no se pueden desactivar, dan un mensaje claro, y ese aviso deja de mostrarse en cuanto hay video. Comprobado con pruebas de C# y compilando la app; **no se ha visto en pantalla**.

## Comprobado

- **Ajustes:** cuatro pruebas del servicio (tres fallaban antes con el mismo error) y una real: se graba una ventana, se minimiza, se pide «Ligera» por el canal de la app, espera, se restaura y vuelve a grabar a 30 FPS con el reintento que lanza el servidor.
- **Selector:** con la lista retrasada a propósito, salía vacío como en el caso real; con la corrección, aparecen las tarjetas. En la versión publicada, 5 aperturas seguidas con todas.
- **Versión publicada y aislada, con el programa cerrado:** Inicio muestra el aviso, «Ligera» se elige sin error y se guarda, y el registro no creció en 40 s de espera.

En dos tandas intermedias el selector de prueba apareció cerrado después de cargar. Con el cierre registrado no volvió a ocurrir (solo se cerró al pulsar «Cancelar»), y no se estableció quién o qué lo cerró entonces.

## Pendiente

- **Elegir en el selector un programa minimizado sigue rechazándose,** ahora con un mensaje claro. Podría aceptarse y esperar.
- Un fallo de codificación que no se resuelve solo sigue reintentando sin fin y escribiendo cada ruta rechazada (ADR-051).
