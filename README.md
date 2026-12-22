# Pixel Isla

Una isla flotante y una barra de tareas propia para Windows 11, escritas en Rust.

La isla vive en el borde de arriba de la pantalla: enseña la música, los avisos y lo que está pasando en el PC, y se abre en una tarjeta con pestañas al acercar el ratón. La barra, abajo, sustituye a la de Windows mientras el programa está abierto.

![Pestaña Agentes de la isla](docs/capturas/agentes.png)

> Proyecto personal en desarrollo. Lo uso a diario en mi PC, pero no tiene instalador ni versiones publicadas.

## Qué hace

**Isla**
- Música con carátula, visualizador y letras.
- Avisos de volumen, brillo, bloqueo de mayúsculas, Bluetooth, batería y descargas.
- Seguimiento de agentes de IA (Claude Code, Codex, Antigravity): qué hacen y cuándo esperan respuesta.
- Portapapeles cifrado, estante para archivos, controles rápidos, capturas y grabación de pantalla.
- Widgets: calendario, tiempo, temporizador, uso del equipo y otros.
- API local para mandar avisos desde scripts.

**Barra de tareas**
- Apps ancladas y abiertas, miniaturas de las ventanas, bandeja, reloj y menú Inicio propio.
- Efecto de aumento al pasar el ratón y un Alt+Tab con tres vistas en 3D.
- Widgets de límites de IA, tiempo y accesos a webs.

**Ajustes**, en una ventana aparte y en ocho idiomas.

| Widgets | Controles rápidos |
|:---:|:---:|
| ![Widgets](docs/capturas/widgets.png) | ![Controles rápidos](docs/capturas/controles.png) |
| **Portapapeles** | **Ajustes** |
| ![Portapapeles](docs/capturas/portapapeles.png) | ![Ventana de Ajustes](docs/capturas/ajustes.png) |

![Barra de tareas](docs/capturas/barra.png)

Las imágenes las genera el propio programa con datos de ejemplo.

## De dónde sale

No está hecho desde cero:

- **Parte del código viene de [Muelle](https://github.com/crafter-station/muelle)**, un dock para Windows con licencia MIT de crafter-station y sus colaboradores. De ahí salen la base gráfica, el seguimiento de ventanas, el lector de música y los límites de IA, entre otras piezas. Los avisos de licencia están en [LICENSE](LICENSE) y [NOTICE.md](NOTICE.md).
- **La idea y buena parte del comportamiento se inspiran en programas comerciales** que llevan la «isla» y el dock de Apple a Windows. Pixel Isla no tiene relación con ellos.

## Cómo se ha hecho

He dirigido el proyecto con agentes de IA: yo decidía qué tenía que hacer el programa, elegía entre diseños, lo probaba en mi PC y señalaba los fallos; los agentes escribían el código y otros distintos lo revisaban. Me interesaba comprobar hasta dónde se puede llegar así con un programa de escritorio de verdad, que toca partes delicadas de Windows.

## Cómo está por dentro

| Carpeta | Qué contiene |
|---|---|
| `apps/pixel-isla` | La isla y la barra, dibujadas con Direct2D y Windows Composition |
| `apps/settings` | La ventana de Ajustes: Tauri, React y TypeScript |
| `crates/pixel-core` | Lógica y geometría, sin depender de Windows |
| `crates/pixel-shell` | Trato con Windows: ventanas, bandeja, teclado, audio |
| `crates/pixel-config` | Configuración |

## Compilar

Hace falta Windows 11, [Rust](https://rustup.rs) con las herramientas de C++ de Visual Studio, [Node.js](https://nodejs.org) y [pnpm](https://pnpm.io).

```powershell
cd apps/settings
pnpm install --frozen-lockfile
pnpm build
cd ../..
cargo build --release -p pixel-isla -p pixel-isla-ajustes
```

Los dos programas quedan en `target\release`. Las pruebas se pasan con `cargo test --workspace` y, dentro de `apps/settings`, con `pnpm test`.

## Usar

- `pixel-isla.exe` abre la isla y la barra. **Al abrirse esconde la barra de tareas de Windows**; vuelve al cerrarlo.
- `pixel-isla.exe --quit` lo cierra.
- `pixel-isla.exe --autostart on` hace que arranque con Windows; `off` lo quita.

La configuración está en `%APPDATA%\PixelIsla\config.json` y el registro, en `pixel-isla.log`, en la misma carpeta.

## Privacidad

No hay cuentas ni telemetría. El widget de límites de IA viene encendido: lee la sesión que Claude Code, Codex y las demás herramientas guardan en el PC y pregunta el consumo a su propio servicio. Se apaga en Ajustes. La lista de servicios externos está en [NOTICE.md](NOTICE.md).

## Qué falta

- Probarlo en otros equipos: solo se ha usado en los míos.
- La conexión con el agente Hermes y el uso del móvil como mando.
- Un instalador firmado. Para leer las notificaciones de Windows hay que registrar antes una identidad local ([cómo se hace](docs/isla-identidad.md)).

## Licencia

[MIT](LICENSE). Los nombres y logotipos de terceros son de sus dueños; el detalle está en [NOTICE.md](NOTICE.md).
