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

Medido en release con dos monitores (1440×900 + 1920×1080):

| Métrica | Valor |
|---|---|
| RAM en reposo (RSS) | ~7.5 MB |
| Pico de RAM (VmHWM) | ~8.1 MB |
| CPU en reposo | ~0% |
| Binario (stripped) | ~3.6 MB |
| Objetivo de diseño | < 50 MB |

## Roadmap

- [x] **Fase 1** — esqueleto layer-shell multi-monitor, renderer CPU, config KDL, workspaces + reloj.
- [ ] **Fase 2** — widgets: CPU, RAM, temperatura, volumen, batería, red, ventana activa, MPRIS.
- [ ] **Fase 3** — interacción y popups: launcher, notificaciones, lockscreen, calendario, menú de energía.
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

## Configuración

Por defecto se lee `$XDG_CONFIG_HOME/happy-shell/config.kdl` (o `~/.config/happy-shell/config.kdl`)
si existe; si no, se usan los valores por defecto. También puedes pasar `--config <ruta>`.

```sh
happy-shell --print-config > ~/.config/happy-shell/config.kdl
```

Ejemplo:

```kdl
palette {
    bg "#0c141bee"      // #rrggbb o #rrggbbaa
    fg "#dbe3ed"
    accent "#8ecdf8"
    urgent "#ffaea4"
    muted "#8b95a1"
    surface "#ffffff1c"
}

bar {
    height 34
    margin-top 6
    margin-sides 8
    font "JetBrainsMono Nerd Font"
    font-size 13
    radius 12
    padding 12
    gap 10

    modules-left "workspaces"
    modules-center ""
    modules-right "clock"

    clock-format "%H:%M"
}
```

Opciones de línea de comandos: `--config <ruta>`, `--print-config`, `--version`, `--help`.

## Uso con niri

Añade a `~/.config/niri/config.kdl`:

```kdl
spawn-at-startup "happy-shell"
```

(o la ruta absoluta al binario). Si aún tienes waybar, quita su `spawn-at-startup`.

## Estructura

```
src/
├── main.rs      # bucle de eventos (calloop + Wayland + canal IPC de niri + tick de 1 s)
├── app.rs       # estado Wayland: superficies layer-shell por output, puntero, buffers shm
├── bar.rs       # layout y dibujo de la barra + regiones clicables
├── render.rs    # renderer CPU (tiny-skia) y texto (cosmic-text) → buffer ARGB
├── niri.rs      # cliente IPC de niri (eventos y acciones)
└── config.rs    # parseo de la config KDL
```

Dependencias principales: `smithay-client-toolkit`, `calloop`, `tiny-skia`, `cosmic-text`,
`kdl`, `niri-ipc`, `chrono`, `anyhow`.

## Licencia

MIT — ver [LICENSE](LICENSE).
