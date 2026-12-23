# Vela: propuestas de rediseño

Dos direcciones terminadas para elegir, comparadas con la app de hoy. Son maquetas: no se ha tocado el código de la app. Todos los servidores, usuarios y archivos que se ven son inventados.

**Recomendación: Workbench.** Resuelve casi toda la fricción encontrada sin cambiar cómo se usa Vela, y se puede entregar en PR pequeños que valen por separado. Two sides es más flexible al copiar entre servidores, pero cuesta mucho más y obliga a reaprender la ventana.

Para probarlas, abre [workbench.html](workbench.html) y [two-sides.html](two-sides.html) en un navegador. Se puede hacer clic, escribir en la terminal, copiar, fallar y reintentar. Al final hay enlaces a cada pantalla.

## Qué frena hoy

Lo que sigue sale de recorrer tareas reales en la app compilada desde `main` y de leer su código.

| # | Problema | Dónde se ve |
|---|---|---|
| 1 | Archivos y terminal se excluyen. Abrir una terminal en una carpeta esconde la carpeta. | [captura](img/now/terminal.png), `details.rs::body` |
| 2 | Una copia en marcha desaparece al mirar otro servidor. Con una subida de 4 GB en web-1 y staging seleccionado, nada en la ventana lo indica. | [captura](img/now/away.png) |
| 3 | Una copia fallida no se puede reintentar. Hay que volver a buscar el origen, seleccionarlo y copiar otra vez. | [captura](img/now/failed.png), `files/transfers.rs` |
| 4 | El estado está repartido en cuatro sitios: tira de transferencias, Edits, aviso de ediciones y Agents. | [captura](img/now/edits.png) |
| 5 | Con 36 servidores se ven unos 11, sin buscador. | [captura](img/now/many.png) |
| 6 | El teclado no sale de los dos paneles: no llega a la lista de servidores y escribir un nombre no busca nada. | [captura](img/now/keyboard.png), `files/pane.rs` |
| 7 | Seleccionar un servidor sin conectar vacía la ventana entera. | [captura](img/now/disconnected.png) |
| 8 | De dónde viene el panel izquierdo se elige en el pie, lejos de la ruta. | [captura](img/now/files.png) |
| 9 | A 736 px la cabecera ocupa dos filas y las rutas quedan en "…s/shop". | [captura](img/now/files-736.png) |
| 10 | El primer arranque pide rellenar un formulario aunque ya tengas los hosts en `~/.ssh/config`. | [captura](img/now/empty.png) |
| 11 | Las pestañas de terminal se llaman "Terminal 1", "Terminal 2". | [captura](img/now/terminal.png) |

## Pasos por tarea

Un paso es un clic, un doble clic, una combinación de teclas o una palabra escrita. En las maquetas los contó un programa que hace cada tarea con ratón y teclado de verdad, a 1100 y a 736 px. Los de la app de hoy están contados a mano.

| Tarea | Hoy | Workbench | Two sides |
|---|---|---|---|
| Conectar a `logs` entre 36 servidores | desplazarse, buscar a ojo y doble clic; imposible con teclado | 3, con teclado | 3, con teclado |
| Encontrar `nginx.conf` | 2, si sabes la carpeta | 3, sin saberla* | 3, sin saberla* |
| Copiar de local a web-1 | 2 | 2 | 2 |
| Copiar de web-1 a web-2 | 4 | 4 | 4 |
| Editar un archivo y ver que se subió | 1 | 1 | 1 |
| Terminal en una carpeta, viendo los archivos | no se puede | 2 | 2 |
| Reintentar una subida fallida desde otro servidor | 5 o más, y sin aviso | 1 | 1 |
| Ir a web-2 y volver | 2 clics | 2 teclas | 2 teclas |
| Primer servidor, ya en `~/.ssh/config` | unos 7 | 1 | 1 |

**Donde no mejoran:** copiar, también entre servidores, y editar un archivo cuestan lo mismo que hoy. Desconectar pasa de un clic a dos en ambas.

\* La búsqueda de archivos solo mira en carpetas que Vela ya ha listado. La maqueta las da todas por listadas; en la app, una carpeta sin abrir no saldría.

---

## 1. Workbench

> Un servidor es una mesa de trabajo: sus archivos y su terminal se ven juntos.

| Hoy | Workbench |
|---|---|
| ![La app de hoy con la terminal abierta](img/now/terminal.png) | ![Archivos arriba y terminal abajo](img/workbench/both.png) |
| ![Hoy, con otro servidor seleccionado, la subida no se ve](img/now/away.png) | ![El fallo de web-1 se lee y se reintenta desde web-2](img/workbench/failed.png) |
| ![Hoy, 36 servidores](img/now/many.png) | ![Lista con buscador y filas de una línea](img/workbench/many.png) |

**Qué cambia**

- **Files, Both y Terminal.** Both pone la terminal debajo de los archivos. Un servidor se abre en Files, la terminal solo arranca cuando la pides y Vela recuerda tu elección para cada uno.
- **Una tira abajo**, siempre visible, con las terminales de ese servidor y **Activity**: copias, ediciones y agentes de todos los servidores. Si algo falla, el motivo y Retry aparecen ahí mismo.
- **Lista de servidores** con buscador, filas de una línea y los abiertos arriba. Cada uno enseña su progreso o su fallo.
- **Ctrl+K** salta a un servidor, un archivo o una acción. También se abre pulsando el nombre del servidor.
- **Cada panel dice de dónde es** junto a su ruta, y ahí se cambia. Con algo seleccionado aparece "Copy to web-2 F5".
- **Escribir en una lista filtra** por nombre.
- **Un servidor sin conectar conserva tus archivos locales** a la izquierda.
- **El primer arranque** ofrece los hosts de `~/.ssh/config`.

**Dónde van las cosas que se mueven**

| Hoy | Workbench |
|---|---|
| Edits, Agents | Activity |
| Disconnect, Open in Kitty, MCP | Menú ⋯ de la cabecera, y clic derecho en el servidor |
| "Local ▾" en el pie | Junto a la ruta |
| Avanzar y archivos ocultos | Siguen en la barra; en paneles estrechos, en el menú contextual y con su atajo |

**Qué empeora**

- El modo de MCP ("Ask Before Changes") deja de leerse en la cabecera y pasa al menú ⋯.
- La dirección de cada servidor ya no está en la lista: se ve en la cabecera y al pasar el ratón.
- La tira quita 30 px de alto a los archivos.
- Al conectar, un servidor cambia de sitio en la lista, al grupo Open.

**Coste: L en total**, en nueve PR de tamaño S o M. No necesita parches nuevos de Rune ni más dependencias.

| PR | Tamaño | Archivos principales |
|---|---|---|
| 1. Retry y Activity para todos los servidores | M | `files/transfers.rs`, `files/edits.rs`, `files/workspace.rs`, `mcp/live.rs`, `details.rs` |
| 2. Vista Both, con separador arrastrable | M | `details.rs`, `terminal/tabs.rs`, `components/session_switch.rs`, `files/layout.rs`, `lib.rs` |
| 3. Lista de servidores con buscador | M | `sidebar.rs` |
| 4. Origen junto a la ruta y "Copy to…" | S | `files/view.rs`, `files/source.rs` |
| 5. Menú ⋯ y cabecera de una fila | S | `details.rs`, `components/menu.rs` |
| 6. Ctrl+K | M | archivo nuevo, `lib.rs`, `terminal/input.rs` |
| 7. Filtrar escribiendo | S | `files/pane.rs`, `files/tree.rs` |
| 8. Hosts de `~/.ssh/config` | M | archivo nuevo en `vela-core`, `details.rs` |
| 9. Panel local sin conexión | M | `workspace.rs`, `files/mod.rs`, `details.rs` |

Lo más valioso es el PR 1 y no depende de ningún otro. El 9 es el más delicado, porque hoy el panel local se crea con la conexión.

---

## 2. Two sides

> Cada lado enseña cualquier sitio: este ordenador, los archivos de un servidor o su terminal.

| Hoy | Two sides |
|---|---|
| ![La app de hoy](img/now/files.png) | ![Dos lados con pestañas](img/two-sides/files.png) |
| ![Hoy, terminal sin archivos](img/now/terminal.png) | ![Terminal a la izquierda y archivos a la derecha](img/two-sides/terminal.png) |
| ![Hoy, 36 servidores](img/now/many.png) | ![Página de sitios en un lado](img/two-sides/many.png) |

**Qué cambia**

- **No hay barra lateral.** Cada lado tiene sus pestañas: carpetas locales, servidores y terminales, mezclados como quieras.
- **"+" abre una página de sitios** en ese lado, con buscador y todos los servidores.
- **Dos servidores a la vez es lo normal**, no un caso especial.
- **Doble clic en una pestaña** hace que ese lado ocupe la ventana.
- Abajo, una fila con la actividad de todos los servidores, Retry, actualizaciones y Settings.
- Ctrl+K, filtrar escribiendo, "Copy to…" y el primer arranque, igual que en Workbench.

**Dónde van las cosas que se mueven:** Edits y Agents, a la fila de actividad. Disconnect, Open in Kitty, MCP, el candado y la dirección, al menú ⋯ de cada lado. Fijar, editar, duplicar y borrar, al clic derecho en la pestaña y a ese mismo menú. Reordenar servidores, con su animación, a la página de sitios (la maqueta no lo muestra).

**Qué mejora sobre Workbench:** los archivos ganan los 232 px de la barra lateral, y puedes tener un servidor distinto a cada lado sin que uno sea "el principal".

**Qué empeora**

- Los servidores dejan de estar a la vista: hay que abrir la página para verlos.
- "Open Terminal Here" tapa el otro lado, normalmente tus archivos locales.
- Una terminal en medio lado tiene unas 54 columnas a 1100 px, y `ls -l` se parte. Por debajo de 1000 px los lados se apilan y se arregla.
- A 640 px los nombres de las pestañas se cortan ("web…").
- El candado del intercambio de claves solo se ve en el menú.

**Coste: XL.** Hoy cada conexión es dueña de sus dos paneles y de sus terminales; aquí lo serían los lados, así que cambia la base de `workspace.rs` y `files/`. Tampoco necesita parches de Rune.

| PR | Tamaño | Archivos principales |
|---|---|---|
| 1. Retry y Activity para todos los servidores | M | los mismos que en Workbench |
| 2. Paneles y terminales fuera de la conexión, sin cambio visible | L | `workspace.rs`, `files/mod.rs`, `files/workspace.rs`, `terminal/tabs.rs` |
| 3. Pestañas por lado | L | `details.rs`, `files/view.rs`, `terminal/tabs.rs` |
| 4. Página de sitios y retirada de la barra lateral | L | `sidebar.rs`, `details.rs` |
| 5. Terminales como pestañas, apilado y ventana completa | M | `terminal/*`, `details.rs` |
| 6. Menú ⋯, Ctrl+K, filtro y `~/.ssh/config` | M | como en Workbench |

Los PR 3 y 4 tendrían que salir en la misma versión: entre uno y otro habría barra lateral y pestañas haciendo lo mismo.

---

## Puntuación

De 1 a 5, con pesos fijados antes de puntuar. Son juicios míos; el detalle y las iteraciones están en [LOG.md](LOG.md).

| | Pasos | Jerarquía | Aprendizaje | Densidad | Teclado | Identidad | Viabilidad | Media |
|---|---|---|---|---|---|---|---|---|
| Hoy | 2,5 | 3 | 4 | 2,5 | 2 | 4 | 5 | 3,18 |
| **Workbench** | 4,5 | 4 | 4,5 | 4 | 4 | 4 | 4 | **4,18** |
| Two sides | 4,5 | 3,5 | 3 | 4 | 4 | 3,5 | 2,5 | 3,64 |

## Ideas sueltas que valen elijas lo que elijas

- **Retry** en las copias fallidas.
- **Avisar en la lista** de que un servidor tiene una copia en marcha o fallida.
- **Buscador de servidores.**
- **Filtrar escribiendo** en una lista de archivos.
- **Hosts de `~/.ssh/config`** en el primer arranque.
- **Nombrar las pestañas de terminal** por su carpeta u orden.
- **"Copy to web-2 F5"** en lugar de una flecha sin texto.
- **Error pequeño:** un fallo de SFTP sin motivo se muestra como `SFTP failed\u{a}The server…`, con el salto de línea escrito en texto ([captura](img/now/transfer-error.png)).

## Direcciones descartadas

- **Sessions** (servidores en pestañas arriba y una página de inicio): cada mejora la acercaba a Workbench, y abrir otro servidor obligaba a salir del actual. De aquí salen el origen junto a la ruta y la página de sitios.
- **Console** (una barra para ir a todo y una columna de actividad): depende de aprenderse la barra y esconde los servidores que no están abiertos ni fijados. De aquí sale Ctrl+K.

## Para decidir aparte

- **Ctrl+K dentro de la terminal** es "borrar hasta el final de la línea" en Linux y Windows. En las maquetas, con la terminal enfocada se usa Ctrl+Shift+K. En macOS, ⌘K no choca con el shell.
- **MCP en la cabecera.** Si quieres seguir viendo el modo de un vistazo, cabe junto al candado a partir de unos 900 px.

## Qué no está comprobado

- Memoria, arranque y consumo en reposo. Son maquetas; el diseño evita costes nuevos (la terminal arranca al pedirla y nada se anima en reposo), pero habrá que medirlo en cada PR.
- El arrastre de archivos con otras aplicaciones y el cristal esmerilado con estas disposiciones.
- macOS y Windows, salvo que las maquetas usan los atajos de macOS allí.
- Ningún usuario las ha probado: los pasos están medidos, la facilidad de aprendizaje es una estimación.

## Todas las pantallas

Settings y el formulario de servidor **no cambian** en ninguna de las dos; las maquetas los dibujan simplificados. La tarjeta de aprobación de MCP conserva textos, orden, foco y la espera de 700 ms.

| Pantalla | Hoy | Workbench | Two sides |
|---|---|---|---|
| Archivos | [claro](img/now/files.png) · [oscuro](img/now/files-dark.png) · [736 px](img/now/files-736.png) | [claro](img/workbench/files.png) · [oscuro](img/workbench/files-dark.png) · [736 px](img/workbench/files-736.png) | [claro](img/two-sides/files.png) · [oscuro](img/two-sides/files-dark.png) · [736 px](img/two-sides/files-736.png) |
| Archivos y terminal | — | [claro](img/workbench/both.png) · [oscuro](img/workbench/both-dark.png) | — |
| Terminal | [claro](img/now/terminal.png) · [oscuro](img/now/terminal-dark.png) · [736 px](img/now/terminal-736.png) | [claro](img/workbench/terminal.png) · [oscuro](img/workbench/terminal-dark.png) · [736 px](img/workbench/terminal-736.png) | [claro](img/two-sides/terminal.png) · [oscuro](img/two-sides/terminal-dark.png) · [736 px](img/two-sides/terminal-736.png) |
| 36 servidores | [claro](img/now/many.png) · [736 px](img/now/many-736.png) | [claro](img/workbench/many.png) · [736 px](img/workbench/many-736.png) | [claro](img/two-sides/many.png) · [736 px](img/two-sides/many-736.png) |
| Dos servidores | — | [claro](img/workbench/relay.png) | [claro](img/two-sides/relay.png) |
| Ctrl+K | — | [claro](img/workbench/palette.png) | [claro](img/two-sides/palette.png) |
| Filtrar escribiendo | — | [claro](img/workbench/filter.png) | [claro](img/two-sides/filter.png) |
| Copia en marcha | [claro](img/now/transfer.png) | [claro](img/workbench/transfer.png) | [claro](img/two-sides/transfer.png) |
| Copia fallida | [claro](img/now/failed.png) · [oscuro](img/now/failed-dark.png) | [claro](img/workbench/failed.png) · [oscuro](img/workbench/failed-dark.png) · [736 px](img/workbench/failed-736.png) | [claro](img/two-sides/failed.png) · [oscuro](img/two-sides/failed-dark.png) · [736 px](img/two-sides/failed-736.png) |
| Ediciones | [claro](img/now/edits.png) | [claro](img/workbench/edits.png) | [claro](img/two-sides/edits.png) |
| Actividad abierta | — | [claro](img/workbench/activity.png) · [oscuro](img/workbench/activity-dark.png) · [736 px](img/workbench/activity-736.png) | [claro](img/two-sides/activity.png) · [oscuro](img/two-sides/activity-dark.png) · [736 px](img/two-sides/activity-736.png) |
| Sin conectar | [claro](img/now/disconnected.png) · [oscuro](img/now/disconnected-dark.png) | [claro](img/workbench/disconnected.png) · [oscuro](img/workbench/disconnected-dark.png) | [claro](img/two-sides/disconnected.png) · [oscuro](img/two-sides/disconnected-dark.png) |
| Conectando | — | [claro](img/workbench/connecting.png) | [claro](img/two-sides/connecting.png) |
| Error de conexión | [claro](img/now/error.png) · [oscuro](img/now/error-dark.png) | [claro](img/workbench/error.png) · [oscuro](img/workbench/error-dark.png) | [claro](img/two-sides/error.png) · [oscuro](img/two-sides/error-dark.png) |
| Primer arranque | [claro](img/now/empty.png) · [oscuro](img/now/empty-dark.png) | [claro](img/workbench/empty.png) · [oscuro](img/workbench/empty-dark.png) · [736 px](img/workbench/empty-736.png) | [claro](img/two-sides/empty.png) · [oscuro](img/two-sides/empty-dark.png) · [736 px](img/two-sides/empty-736.png) |
| Formulario | [claro](img/now/form.png) · [oscuro](img/now/form-dark.png) | [claro](img/workbench/form.png) · [oscuro](img/workbench/form-dark.png) · [736 px](img/workbench/form-736.png) | [claro](img/two-sides/form.png) · [oscuro](img/two-sides/form-dark.png) · [736 px](img/two-sides/form-736.png) |
| Settings | [claro](img/now/settings.png) · [oscuro](img/now/settings-dark.png) | [claro](img/workbench/settings.png) · [oscuro](img/workbench/settings-dark.png) · [736 px](img/workbench/settings-736.png) | [claro](img/two-sides/settings.png) · [oscuro](img/two-sides/settings-dark.png) · [736 px](img/two-sides/settings-736.png) |
| Settings, Terminal | [claro](img/now/settings-terminal.png) | — | — |
| Aprobación MCP | [claro](img/now/approval.png) · [oscuro](img/now/approval-dark.png) · [736 px](img/now/approval-736.png) | [claro](img/workbench/approval.png) · [oscuro](img/workbench/approval-dark.png) · [736 px](img/workbench/approval-736.png) | [claro](img/two-sides/approval.png) · [oscuro](img/two-sides/approval-dark.png) · [736 px](img/two-sides/approval-736.png) |
| Menú contextual | — | [claro](img/workbench/menu.png) | [claro](img/two-sides/menu.png) |

En los HTML puedes ir a una pantalla concreta con `#s=` y cambiar el tema: `workbench.html#s=failed&mode=dark&theme=forest`. Pantallas: `files`, `both` (solo Workbench), `terminal`, `many`, `relay`, `palette`, `filter`, `failed`, `transfer`, `edits`, `activity`, `disconnected`, `connecting`, `error`, `empty`, `form`, `settings`, `approval`, `menu`. Temas: `vela`, `raspberry`, `forest`, `ocean`, `amber`, `lavender`.
