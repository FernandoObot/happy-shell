# happy-shell

[github.com/FernandoObot/happy-shell](https://github.com/FernandoObot/happy-shell)

Un shell ligero para [niri](https://github.com/YaLTeR/niri) en Wayland, escrito en Rust.

La barra se dibuja con renderizado por software (`tiny-skia` + `cosmic-text`) directamente
sobre `wl_shm` usando `wlr-layer-shell`, sin GTK, Qt ni Electron.

![Barra de happy-shell](docs/bar.png)

## Diseño

Inspirado en [yami](https://github.com/Trendorin/yami): grafito oscuro y **un solo color de
acento** del que se deriva toda la paleta, fuente pixel (Terminess Nerd Font Mono, OFL),
borde de 1 px, separadores finos y medidores de bloques con brillo superior de 1 px
(`cpu ▮▮▮▯▯▯ 21%`, `ram ▮▮▮▮▯▯ 4.3G`, `temp ▮▮▮▯▯▯ 46°C`).

- `palette { accent "#9d4edd" }` reconstruye los tonos de grafito (panel, texto, tenue,
  borde, ember para estados críticos…) a partir del acento; cualquier clave explícita
  (`bg`, `fg`, `border`, `muted`, `urgent`, `ok`, `surface`, `surface-hi``) sobreescribe lo derivado.
- La barra es una superficie completa con fondo redondeado, borde de 1 px (`border-width`) y
  separadores entre módulos (`separator "line" | "dot" | "none"`). Los botones multimedia
  (`media-prev/play/next`) van pegados al widget MPRIS sin separador.
- Cualquier widget acepta `{gauge}` en su formato y `gauge N` (segmentos, 0 lo desactiva);
  por defecto CPU, RAM y temperatura usan 6 segmentos de 8×10 px.
- Los glifos de iconos (áreas Unicode de uso privado, Nerd Font) se detectan solos y se
  dibujan con su propia fuente y tamaño (`icon-font`, `icon-size`) centrados respecto al
  texto, para que iconos y letras queden a la par aunque la fuente del texto sea pixel.

## Estado

**Fase 1** — barra layer-shell multi-monitor, renderer CPU, config KDL.

**Fase 2** — todos los widgets de la waybar original (los workspaces de niri existen como
módulo opcional `workspaces`, desactivado por defecto; si no se usa, no se abre ni el socket IPC).

**Fase 3** — interacción y popups (dibujados por el propio shell, sin rofi/fuzzel):

- **Launcher** (botón `󰍉` de la barra, `happy-shell launcher` o `Mod+Return`): cuadrícula de
  iconos de 5 columnas con buscador arriba, **centrada exactamente en la pantalla**, como un
  lanzador gráfico pero opaco y con el mismo estilo grafito de la barra. Carga las apps `.desktop` de XDG, Flatpak y Snap con su icono
  (tema de iconos en PNG o SVG vía `rsvg-convert`, o ruta absoluta; si falta, muestra una
  teja con la inicial). Escribe para filtrar, flechas para moverte por la cuadrícula
  (`←→↑↓`, `RePág`/`AvPág`, `Inicio`/`Fin`), rueda del ratón para desplazar, `Enter` para
  abrir, `Esc` para cerrar, clic para lanzar. Las apps con `Terminal=true` usan `terminal`
  (por defecto `"kitty -e"`). Los iconos se precargan en segundo plano al arrancar.
- **Calendario** (clic en el reloj o `happy-shell calendar`): mes actual con hoy resaltado en
  acento, flechas o `←`/`→` para cambiar de mes, `Esc` o clic en un día para cerrar.
- Todos los popups comparten el diseño de la barra: panel grafito opaco, borde de 1 px, mismo
  radio y fuente pixel, selección en el color de acento.
- **Menú de energía nativo** (botón de power o `happy-shell power`): Apagar, Reiniciar,
  Suspender y Cerrar sesión; navegable con ratón o `↑`/`↓`/`Enter`/`Esc`. Los comandos se
  pueden sobreescribir en `modules { power { shutdown "..." } }`.
- **Notificaciones**: servidor `org.freedesktop.Notifications` propio (zbus) con toasts
  apilados bajo la barra a la derecha (máx. 3 visibles, 2 líneas de cuerpo con ajuste,
  tiempo de expiración del cliente, clic para descartar, señal `NotificationClosed`).
  Si otro daemon (mako, dunst…) tiene el nombre, espera en segundo plano y toma el relevo
  en cuanto se detiene; no hay conflicto mientras conviven.
- **Control por IPC**: `happy-shell launcher|power|calendar|reading|close` habla por un socket
  Unix (`$XDG_RUNTIME_DIR/happy-shell.sock`) con la instancia en marcha, ideal para atajos de
  niri.
- **Modo lectura** (módulo `reading`, icono bombilla `󰌵`, a la izquierda del micrófono, o
  `happy-shell reading`): un clic **cicla entre tres estados**:
  1. **Apagado** (icono tenue).
  2. **Luz cálida** (icono en acento): tabla gamma con la luz azul reducida vía
     `zwlr_gamma_control_v1` en todos los monitores, sin gammastep/redshift.
  3. **Blanco y negro** (icono claro): overlay transparente a pantalla completa por monitor
     (namespace `happy-shell-mono`) y niri desatura todo lo que queda detrás mediante una
     `layer-rule` con `background-effect { xray false; blur false; noise 0; saturation 0 }`
     (en GPU, sin coste de CPU para el shell; el buffer shm es disperso y no ocupa RAM real).
  Al volver a apagado o cerrar el shell se restauran gamma y color originales.
- Los popups se colocan en el **monitor enfocado** (vía IPC de niri) usando anclaje inferior
  para que las zonas exclusivas de la barra no los desplacen.

| Widget | Fuente | Notas |
|---|---|---|
| `clock` | chrono | formato `strftime` |
| `cpu` | `/proc/stat` | uso en ventana de 2 s + gauge |
| `memory` | `/proc/meminfo` | usado/total/porcentaje + gauge |
| `temperature` | `/sys/class/thermal` | zona configurable, gauge y formato crítico |
| `backlight` | `/sys/class/backlight` | iconos por porcentaje |
| `battery` | `/sys/class/power_supply` | estados charging/full/plugged/crítico |
| `network` | `nmcli` (cada 15 s + refresco al clic) | wifi / ethernet / desconectado |
| `bluetooth` | `bluetoothctl` (cada 10 s + refresco al clic) | encendido / conectado / deshabilitado, toggle integrado |
| `volume` / `pulseaudio` | `pactl subscribe` (event-driven) | volumen, mute, scroll ±5 %, clic = mute |
| `microphone` / `pulseaudio#microphone` | `pactl subscribe` | estado de mute del source |
| `mpris` | `playerctl` (cada 2 s + refresco al clic) | título/artista truncados, icono por reproductor, estado pausa |
| `media-prev` / `media-play` / `media-next` | MPRIS | controles de reproducción |
| `tray` | D-Bus SNI (`StatusNotifierWatcher` + `StatusNotifierItem`) | zbus; iconos por tema (PNG) o `IconPixmap`; clic = Activate, clic derecho = ContextMenu |
| `power` | menú de energía nativo | clic abre el popup; comandos configurables |
| `launcher` | `.desktop` (XDG/Flatpak/Snap) | botón `󰍉` que abre el launcher |
| `reading` | `zwlr_gamma_control_v1` + overlay con `layer-rule` | modo lectura en 3 estados: apagado → luz cálida → blanco y negro; icono `󰌵` |
| `workspaces` (opcional) | IPC de niri | por output, clic para enfocar; añádelo a `modules-left` si lo quieres |

Medido en release con dos monitores (1440×900 + 1920×1080) y todos los widgets activos:

| Métrica | Valor |
|---|---|
| RAM en reposo (RSS, proceso barra) | ~15–19 MB |
| Pico de RAM (VmHWM) | ~17–21 MB |
| Helper `pactl subscribe` (hijo) | ~5.7 MB |
| **Total shell + helper** | **~25 MB** |
| CPU en reposo (proceso + hijos de polling) | ~2.5–3 % de un núcleo |
| Binario (stripped) | ~5.7 MB |
| Objetivo de diseño | < 50 MB |

## Roadmap

- [x] **Fase 1** — esqueleto layer-shell multi-monitor, renderer CPU, config KDL, workspaces + reloj.
- [x] **Fase 2** — widgets: CPU, RAM, temperatura, brillo, batería, red, bluetooth, volumen, micro, MPRIS, controles multimedia, bandeja SNI, power; diseño grafito + acento.
- [x] **Fase 3** — popups propios (overlay layer-shell + teclado): launcher, calendario, menú de energía nativo, notificaciones (servidor D-Bus + toasts) e IPC para atajos.
- [ ] **Fase 3b** — pendiente: lockscreen (ext-session-lock + PAM) y menús contextuales DBusMenu de la bandeja.
- [ ] **Fase 4** — script instalador e integración con niri/systemd de usuario.

## Compilar

Requisitos en Debian/Ubuntu:

```sh
sudo apt install build-essential pkg-config libxkbcommon-dev
# y un toolchain reciente de Rust (rustup)
```

```sh
cargo build --release
./target/release/happy-shell
```

Tests: `cargo test`.

La fuente por defecto de la config de ejemplo es **Terminess Nerd Font Mono** (OFL, la misma
que usa yami). Si no la tienes, cópiala a `~/.local/share/fonts/` y ejecuta `fc-cache -f`;
si falta, cosmic-text usa la fuente por defecto del sistema.
Para los iconos SVG de las apps (y de la bandeja) se usa `rsvg-convert` si está instalado
(`sudo apt install librsvg2-bin`); sin él solo se cargan iconos PNG o `IconPixmap`.

Herramientas opcionales que usan los widgets (si faltan, el widget simplemente no
muestra datos o su acción no hace nada): `nmcli`, `bluetoothctl`, `pactl`, `wpctl`,
`playerctl`. Las acciones por defecto también referencian `kitty`, `btop`,
`blueman-manager`, `nm-connection-editor` y `pavucontrol`.

## Configuración

Por defecto se lee `$XDG_CONFIG_HOME/happy-shell/config.kdl` (o `~/.config/happy-shell/config.kdl`)
si existe; si no, se usan los valores por defecto. También puedes pasar `--config <ruta>`.

```sh
happy-shell --print-config > ~/.config/happy-shell/config.kdl
```

La config tiene tres bloques:

```kdl
palette {
    accent "#9d4edd"   // el resto del grafito se deriva de aquí
}

bar {
    height 30
    margin-top 5
    margin-sides 10
    font "Terminess Nerd Font Mono"
    font-size 14
    icon-font "JetBrainsMono Nerd Font" // solo para iconos Nerd (vacío = la del texto)
    icon-size 15                        // tamaño de iconos (0 = igual que font-size)
    radius 5
    padding 10
    gap 10
    border-width 1      // borde de 1 px (0 lo desactiva)
    separator "line"    // "line" | "dot" | "none"
    modules-left "cpu" "memory" "temperature" "tray"
    modules-center "bluetooth" "clock" "network"
    modules-right "mpris" "media-prev" "media-play" "media-next" "microphone" "volume" "backlight" "battery" "power"
    clock-format "%H:%M"
}

modules {
    cpu {
        format "cpu {gauge} {usage}%"
        gauge 6
    }
    // ...
}
```

Ejemplo completo y comentado en [`config/config.kdl`](config/config.kdl).

Placeholders disponibles en los formatos: `{gauge}`, `{usage}`, `{used}`, `{total}`,
`{percentage}`, `{temperatureC}`, `{icon}`, `{capacity}`, `{timeTo}`, `{volume}`,
`{title}`, `{artist}`, `{player_icon}`, `{status_icon}`, `{essid}`, `{name}`,
`{device_alias}`, `{num_connections}`, `{format_source}`, `{percent}`. Se admite
precisión tipo `{used:0.1f}`.

Acciones por widget: `click`, `click-right`, `scroll-up`, `scroll-down`.
Una cadena vacía (`click ""`) desactiva la acción por defecto.

Órdenes para la instancia en marcha (p. ej. desde atajos de niri):

```sh
happy-shell launcher   # abre/cierra el launcher
happy-shell power      # abre/cierra el menú de energía
happy-shell calendar   # abre/cierra el calendario
happy-shell reading    # cicla el modo lectura: apagado -> luz cálida -> blanco y negro
happy-shell close      # cierra cualquier popup
```

Opciones de línea de comandos: `--config <ruta>`, `--print-config`, `--version`, `--help`.

## Uso con niri

Añade a `~/.config/niri/config.kdl`:

```kdl
spawn-at-startup "happy-shell"
```

(o la ruta absoluta al binario). Si aún tienes waybar, quita su `spawn-at-startup`.

Atajos de ejemplo en `~/.config/niri/config.kdl`:

```kdl
Mod+Return hotkey-overlay-title="Lanzador: happy-shell" { spawn "happy-shell" "launcher"; }
Mod+Shift+E hotkey-overlay-title="Energía: happy-shell" { spawn "happy-shell" "power"; }
```

(Instala el binario en tu PATH, p. ej. un enlace en `~/.local/bin/happy-shell`.)

Para que las notificaciones las dibuje happy-shell, detén `mako` (o quítalo del arranque):
happy-shell toma `org.freedesktop.Notifications` automáticamente en cuanto queda libre.

Para el modo **blanco y negro** de `reading`, añade esta regla a `~/.config/niri/config.kdl`
(sin ella el tercer estado no desatura nada):

```kdl
layer-rule {
    match namespace="^happy-shell-mono$"
    background-effect {
        xray false
        blur false
        noise 0
        saturation 0
    }
}
```

La bandeja funciona de dos modos:

- Si otro proceso (p. ej. waybar) es dueño de `org.kde.StatusNotifierWatcher`, happy-shell
  lee la lista de items registrada y los dibuja igualmente.
- Si nadie es dueño del nombre, happy-shell se registra como watcher e implementa
  `org.kde.StatusNotifierWatcher`, de modo que las aplicaciones se registran directamente.

## Estructura

```
src/
├── main.rs            # bucle de eventos (calloop + Wayland + canales + tick de 1 s)
├── app.rs             # estado Wayland: superficies por output, puntero, buffers shm, acciones
├── bar.rs             # layout, widgets, gauges, separadores y regiones clicables
├── popup.rs           # dibujo de launcher (cuadrícula), calendario, energía y toasts
├── launcher.rs        # parseo de .desktop, filtrado y lanzamiento de apps
├── icons.rs           # iconos del tema: PNG, SVG (rsvg-convert), rutas absolutas
├── ipc.rs             # socket de control (happy-shell launcher|power|calendar|reading|close)
├── render.rs          # renderer CPU (tiny-skia) + texto cacheado (cosmic-text) → ARGB
├── niri.rs            # cliente IPC de niri (solo si se usa el módulo workspaces)
├── config.rs          # parseo de la config KDL y paleta derivada del acento
├── state.rs           # estado de todos los widgets y mensajes Update
└── services/
    ├── sys.rs         # /proc y /sys: CPU, RAM, temperatura, brillo, batería
    ├── audio.rs       # pactl subscribe → volumen y mute de sink/source
    ├── network.rs     # nmcli (polling con refresco bajo demanda)
    ├── bluetooth.rs   # bluetoothctl (polling con refresco bajo demanda)
    ├── mpris.rs       # playerctl (polling con refresco bajo demanda)
    ├── tray.rs        # bandeja SNI con zbus: watcher, items, iconos e interacción
    ├── notifications.rs # servidor org.freedesktop.Notifications + expiración
    └── appicons.rs    # precarga en segundo plano de los iconos del launcher
```

Dependencias principales: `smithay-client-toolkit`, `calloop`, `tiny-skia`, `cosmic-text`,
`kdl`, `niri-ipc`, `zbus`, `chrono`, `anyhow`.

## Licencia

MIT — ver [LICENSE](LICENSE). La fuente Terminess Nerd Font Mono es OFL (no se incluye en el repo).
