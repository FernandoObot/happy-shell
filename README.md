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
módulo opcional `workspaces`, desactivado por defecto; si no se usa, no se abre ni el socket IPC):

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
| `power` | comando configurable | por defecto lanza tu menú de apagado |
| `workspaces` (opcional) | IPC de niri | por output, clic para enfocar; añádelo a `modules-left` si lo quieres |

Medido en release con dos monitores (1440×900 + 1920×1080) y todos los widgets activos:

| Métrica | Valor |
|---|---|
| RAM en reposo (RSS, proceso barra) | ~12.5 MB |
| Pico de RAM (VmHWM) | ~12.5 MB |
| Helper `pactl subscribe` (hijo) | ~5.8 MB |
| **Total shell + helper** | **~18 MB** |
| CPU en reposo (proceso + hijos de polling) | ~2.6 % de un núcleo |
| Binario (stripped) | ~5.3 MB |
| Objetivo de diseño | < 50 MB |

## Roadmap

- [x] **Fase 1** — esqueleto layer-shell multi-monitor, renderer CPU, config KDL, workspaces + reloj.
- [x] **Fase 2** — widgets: CPU, RAM, temperatura, brillo, batería, red, bluetooth, volumen, micro, MPRIS, controles multimedia, bandeja SNI, power; diseño grafito + acento.
- [ ] **Fase 3** — interacción y popups: launcher, notificaciones, lockscreen, calendario, menú de energía nativo.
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

Opciones de línea de comandos: `--config <ruta>`, `--print-config`, `--version`, `--help`.

## Uso con niri

Añade a `~/.config/niri/config.kdl`:

```kdl
spawn-at-startup "happy-shell"
```

(o la ruta absoluta al binario). Si aún tienes waybar, quita su `spawn-at-startup`.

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
    └── tray.rs        # bandeja SNI con zbus: watcher, items, iconos e interacción
```

Dependencias principales: `smithay-client-toolkit`, `calloop`, `tiny-skia`, `cosmic-text`,
`kdl`, `niri-ipc`, `zbus`, `chrono`, `anyhow`.

## Licencia

MIT — ver [LICENSE](LICENSE). La fuente Terminess Nerd Font Mono es OFL (no se incluye en el repo).
