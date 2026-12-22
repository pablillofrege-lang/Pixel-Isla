# Pixel Isla

**¿Cansado de tu barra de tareas de Windows?**

Pixel Isla la cambia por una barra minimalista, al estilo de macOS, y añade una isla arriba con lo que necesitas durante el día: música, avisos, portapapeles, temporizador y tus agentes de IA. Todo a mano, sin cambiar de ventana.

- **Minimalista**: una barra flotante y una isla que solo se abre cuando acercas el ratón.
- **Ligera**: unos 18 MB de memoria en reposo.
- **Para el día a día**: lo que usas a todas horas, siempre a la vista o a un gesto del ratón.
- **Totalmente personalizable**: forma, tamaño, colores, temas, widgets, pestañas y atajos.
- **Código abierto**, con licencia MIT y escrita en Rust.

![Barra de tareas](docs/capturas/barra.png)

![Pestaña Agentes de la isla](docs/capturas/agentes.png)

## Instalar

1. **[Descarga el instalador](https://github.com/pablillofrege-lang/Pixel-Isla/releases/latest/download/Pixel-Isla-instalador.exe)** y ábrelo. Hace falta Windows 11 de 64 bits; no pide permisos de administrador.
2. No está firmado, así que Windows puede avisar de que no reconoce la aplicación. Para seguir: **Más información** y **Ejecutar de todas formas**.
3. Abre **Pixel Isla** desde el menú Inicio. La barra de Windows se esconde y vuelve al cerrar el programa.

Para que arranque con Windows, actívalo en Ajustes. Se desinstala como cualquier otra aplicación; si la habías conectado con Claude Code, Codex o Antigravity, desconéctalos antes en Ajustes.

> Proyecto personal en desarrollo. Lo uso a diario, pero en otros equipos se ha probado poco.

## Rendimiento

![Pixel Isla usa 18 MB de memoria en reposo; el Explorador de Windows, 76 MB](docs/capturas/rendimiento.png)

| En reposo | Pixel Isla | Explorador de Windows |
|---|---:|---:|
| Memoria privada | 16-18 MB | 75-77 MB |
| Memoria reservada | 70-73 MB | 315-317 MB |

Son seis medidas en 47 segundos, en un solo equipo (Windows 11, Ryzen 7 7800X3D, 32 GB), con la isla y la barra abiertas y sin la ventana de Ajustes. En ese rato gastó un 0,13 % de un núcleo del procesador.

No es una comparación entre iguales: el Explorador lleva también el escritorio y las carpetas, y **sigue abierto con Pixel Isla**. Usarla no libera esa memoria, le suma la suya. Para medirlo en tu PC, con el programa abierto: `scripts/measure.ps1`.

## Qué hace

**Isla**
- Música con carátula, visualizador y letras.
- Logo y color de la web que suena en el navegador (Netflix, YouTube, Twitch…).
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

Las capturas las genera el propio programa con datos de ejemplo.

## Cómo se ha hecho

He rediseñado un proyecto de código abierto a mi medida y a mis necesidades. Partí de **[Muelle](https://github.com/crafter-station/muelle)**, un dock para Windows con licencia MIT de crafter-station y sus colaboradores.

- **De Muelle vienen** la base gráfica, el seguimiento de ventanas, la forma de sustituir la barra de Windows, el lector de música, los límites de IA y la base de Ajustes, entre otras piezas.
- **Lo que he añadido**: la isla con pestañas, una barra rediseñada, el menú Inicio, el Alt+Tab en 3D, el portapapeles, el estante y los controles rápidos.

Parte de la idea y del comportamiento se inspira en programas comerciales que llevan la «isla» y el dock de Apple a Windows. Pixel Isla no tiene relación con ellos. Los avisos de licencia están en [LICENSE](LICENSE) y [NOTICE.md](NOTICE.md).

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

Los dos programas quedan en `target\release`. Para crear el instalador: `scripts/build-installer.ps1`. Las pruebas se pasan con `cargo test --workspace` y, dentro de `apps/settings`, con `pnpm test`.

## Usar

- `pixel-isla.exe` abre la isla y la barra. **Al abrirse esconde la barra de tareas de Windows**; vuelve al cerrarlo.
- `pixel-isla.exe --quit` lo cierra.
- `pixel-isla.exe --autostart on` hace que arranque con Windows; `off` lo quita.

La configuración está en `%APPDATA%\PixelIsla\config.json` y el registro, en `pixel-isla.log`, en la misma carpeta.

## Privacidad

No hay cuentas ni telemetría. El widget de límites de IA viene encendido: lee la sesión que Claude Code, Codex y las demás herramientas guardan en el PC y pregunta el consumo a su propio servicio. Se apaga en Ajustes. La lista de servicios externos está en [NOTICE.md](NOTICE.md).

Para enseñar el logo de la web que suena, también encendido de serie, lee la barra de direcciones del navegador y pide el logo a esa misma web. Solo usa el nombre de la web, lo guarda en memoria y no lo manda a nadie más. Se apaga en Ajustes.

## Qué falta

- Probarlo en más equipos.
- La conexión con el agente Hermes y el uso del móvil como mando.
- Firmar el instalador, para que Windows no avise al abrirlo. Para leer las notificaciones de Windows hay que registrar antes una identidad local ([cómo se hace](docs/isla-identidad.md)).

## Licencia

[MIT](LICENSE). Los nombres y logotipos de terceros son de sus dueños; el detalle está en [NOTICE.md](NOTICE.md).
