# happy-shell

[github.com/FernandoObot/happy-shell](https://github.com/FernandoObot/happy-shell)

Un shell ligero para [niri](https://github.com/YaLTeR/niri) en Wayland, escrito en Rust.

La barra se dibuja con renderizado por software (`tiny-skia` + `cosmic-text`) directamente
sobre `wl_shm` usando `wlr-layer-shell`, sin GTK, Qt ni Electron.

## Estado

**Fase 1 completada** — barra superior, una superficie por monitor:

- Workspaces de niri por output, con clic para enfocar (vía IPC de niri).
- Reloj configurable (formato `strftime`).
- Configuración en KDL (`~/.config/happy-shell/config.kdl`).
- Paleta de colores, tipografía, altura, márgenes, radios y padding configurables.

**Fase 2 completada** — todos los widgets de la waybar original:

| Widget | Fuente | Notas |
|---|---|---|
| `workspaces` | IPC de niri | por output, clic para enfocar |
| `clock` | chrono | formato `strftime` |
| `cpu` | `/proc/stat` | uso en ventana de 2 s |
| `memory` | `/proc/meminfo` | usado/total/porcentaje |
| `temperature` | `/sys/class/thermal` | zona configurable, formato crítico |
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

Cada widget acepta formato, iconos y acciones (`click`, `click-right`, `scroll-up`,
`scroll-down`) en KDL; ver `config/config.kdl`.

Medido en release con dos monitores (1440×900 + 1920×1080) y todos los widgets activos:

| Métrica | Valor |
|---|---|
| RAM en reposo (RSS, proceso barra) | ~12.3 MB |
| Pico de RAM (VmHWM) | ~12.3 MB |
| Helper `pactl subscribe` (hijo) | ~5.8 MB |
| **Total shell + helper** | **~18 MB** |
| CPU en reposo (proceso + hijos de polling) | ~2.3 % de un núcleo |
| Binario (stripped) | ~5.3 MB |
| Objetivo de diseño | < 50 MB |

## Roadmap

- [x] **Fase 1** — esqueleto layer-shell multi-monitor, renderer CPU, config KDL, workspaces + reloj.
- [x] **Fase 2** — widgets: CPU, RAM, temperatura, brillo, batería, red, bluetooth, volumen, micro, MPRIS, controles multimedia, bandeja SNI, power.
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

La config tiene tres bloques: `palette { ... }`, `bar { ... }` y `modules { <widget> { ... } }`.
Ejemplo completo y comentado en [`config/config.kdl`](config/config.kdl).

Placeholders disponibles en los formatos: `{usage}`, `{used}`, `{total}`, `{percentage}`,
`{temperatureC}`, `{icon}`, `{capacity}`, `{timeTo}`, `{volume}`, `{title}`, `{artist}`,
`{player_icon}`, `{status_icon}`, `{essid}`, `{name}`, `{device_alias}`,
`{num_connections}`, `{format_source}`, `{percent}`. Se admite precisión tipo
`{used:0.1f}`.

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
├── bar.rs             # layout, widgets y regiones clicables (template engine incluido)
├── render.rs          # renderer CPU (tiny-skia) + texto cacheado (cosmic-text) → ARGB
├── niri.rs            # cliente IPC de niri (eventos y acciones)
├── config.rs          # parseo de la config KDL (paleta, barra y opciones de cada widget)
├── state.rs           # estado de todos los widgets y mensajes Update
└── services/
    ├── sys.rs         # /proc y /sys: CPU, RAM, temperatura, brillo, batería (polling en el tick)
    ├── audio.rs       # pactl subscribe → volumen y mute de sink/source
    ├── network.rs     # nmcli (polling con refresco bajo demanda)
    ├── bluetooth.rs   # bluetoothctl (polling con refresco bajo demanda)
    ├── mpris.rs       # playerctl (polling con refresco bajo demanda)
    └── tray.rs        # bandeja SNI con zbus: watcher, items, iconos e interacción
```

Dependencias principales: `smithay-client-toolkit`, `calloop`, `tiny-skia`, `cosmic-text`,
`kdl`, `niri-ipc`, `zbus`, `chrono`, `anyhow`.

## Licencia

MIT — ver [LICENSE](LICENSE).
