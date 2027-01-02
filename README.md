# happy-shell

[![Rust](https://img.shields.io/badge/rust-2024-a8a29c?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![niri](https://img.shields.io/badge/niri-26.04+-8ecdf8)](https://github.com/YaLTeR/niri)
[![Wayland](https://img.shields.io/badge/Wayland-layer--shell-a8a29c)](https://wayland.freedesktop.org)
[![License](https://img.shields.io/badge/license-MIT-a8a29c)](LICENSE)

Un shell ligero para [niri](https://github.com/YaLTeR/niri) en Wayland, escrito en Rust.
Barra, launcher, notificaciones, calendario, menú de energía, modo lectura, pantalla de
inicio/bloqueo y **greeter de arranque para greetd**, dibujados por software (`tiny-skia` +
`cosmic-text`) directamente sobre `wl_shm` con `wlr-layer-shell`, sin GTK, Qt ni Electron.
Inspirado en [yami](https://github.com/Trendorin/yami): grafito oscuro y un solo color de
acento.

![Barra de happy-shell](docs/bar.png)

## Características

- **Barra** — una superficie por monitor, borde de 1 px, separadores y medidores de bloques:
  `launcher` · `cpu` · `memory` · `temperature` · `tray` (SNI) · `bluetooth` · `clock` ·
  `network` · `mpris` + controles multimedia · `reading` · `microphone` · `volume` ·
  `backlight` · `battery` · `power`. Los `workspaces` de niri existen como módulo opcional.
  **Clic izquierdo** en `cpu`, `memory` o `temperature` fuerza un **refresco inmediato**
  de esas métricas (un solo refresco; después todo sigue con su cadencia normal de 1 s).
  Al pasar el cursor sobre cualquier widget aparece un **tooltip** con su valor (brillo %,
  volumen %, batería, temperatura, red…). El scroll de volumen tiene **tope en 200 %**.
  Al cambiar volumen o brillo (scroll en la barra o teclas de niri) aparece abajo en el
  centro un **OSD** estilo GNOME con nuestro diseño: icono, porcentaje y barra; en volumen,
  la barra usa escala 0–200 % con marca en el 100 % y todo lo que pasa de 100 % se pinta en
  ámbar (icono, porcentaje, borde y tramo de barra). En brillo, la escala es 0–100 % con
  marca en el 60 %: por encima de 60 % también pasa a ámbar como aviso. El mismo OSD avisa
  de **batería baja** (ámbar al llegar a `warning`, por defecto 20 %), **batería crítica**
  (rojo al llegar a `critical`, por defecto 10 %), **cargador conectado** (morado, color de
  acento) y **cargador desconectado** (gris de la paleta si la batería está dentro del
  umbral correcto; si está baja/crítica conserva ámbar/rojo). La batería se relee cada
  segundo desde sysfs (unas lecturas minúsculas en caché, ~µs) para que la reacción sea
  inmediata.
- **Launcher** — cuadrícula de 5 columnas de iconos de aplicaciones con buscador, centrada
  en la pantalla. Filtra al escribir, se navega con flechas o rueda del ratón y se lanza con
  `Enter` o clic. Carga los iconos del tema (PNG o SVG con `rsvg-convert`).
- **Calendario** — clic en el reloj: mes actual en español con hoy resaltado, flechas o
  `←`/`→` para cambiar de mes.
- **Menú de energía** — Apagar, Reiniciar, Suspender y Cerrar sesión, con teclado o ratón.
  Los comandos se pueden sobreescribir en la config.
- **Red / Wi-Fi nativo** — clic en el widget `network`: popup propio de Wi-Fi sobre
  **NetworkManager por D-Bus** (sin `nm-applet` ni `nmcli`): lista de redes con señal,
  candado y marca de conectada; conecta a redes abiertas o con perfil guardado y pide la
  contraseña para redes nuevas; interruptor para activar/desactivar el Wi-Fi y botón
  **Actualizar** para escanear. Se maneja con ratón o teclado. El clic derecho sigue abriendo
  `nm-connection-editor`.
- **Popups que se cierran al pulsar fuera** — cualquier popup (calendario, launcher,
  energía, bandeja, red…) se cierra con `Esc`, al elegir una acción o al hacer clic fuera
  de él (superficies de fondo transparentes, sin coste de RAM). La barra sigue siendo
  clicable para cambiar directamente de un popup a otro.
- **Notificaciones** — servidor `org.freedesktop.Notifications` propio con toasts apilados
  bajo la barra a la derecha. Si mako/dunst tiene el nombre, espera y toma el relevo cuando
  se detiene; no hay conflicto mientras conviven.
- **Inicio / bloqueo de sesión** — pantalla tipo GNOME en nuestro estilo: fondo atenuado que
  **sigue tu wallpaper actual** (skwd-wall, por monitor; PNG/JPEG, y si es un vídeo o fondo
  animado usa un **color sólido grafito**, sin texturas; se actualiza solo mientras está
  bloqueado y no consume nada en reposo), barra superior con reloj y botón de energía (menú
  Suspender / Reiniciar / Apagar), **tu foto de perfil** recortada en círculo con anillo morado
  (se detecta sola desde AccountsService de GNOME, o `~/.face` / `~/.face.icon`; si no hay,
  silueta), nombre completo y campo de contraseña con flecha. Usa `ext-session-lock-v1` y verifica la
  contraseña con **PAM** (`libpam.so.0` cargada en tiempo de ejecución, sin cabeceras): se abre
  con `happy-shell lock` / `Super+L` y sustituye a gtklock. Muestra errores ("Contraseña
  incorrecta") y "Comprobando…" mientras autentica.
- **Greeter de arranque (greetd)** — la misma UI de login como pantalla de inicio real,
  sustituyendo a GDM: `happy-shell greeter` corre dentro de una sesión mínima de niri lanzada
  por `greetd`, autentica contra su socket IPC y arranca `niri-session`. No arranca barra,
  bandeja, D-Bus, notificaciones ni servicios; el fondo se pinta una vez y la UI vive en
  superficies layer-shell pequeñas con doble buffer (~25 MB RSS con dos monitores y wallpaper).
  Sigue tu wallpaper mediante un snapshot legible por el usuario greeter (los vídeos usan el
  color sólido). Incluye un **selector de escritorio** (botón bajo la contraseña o `Tab`)
  que detecta las sesiones instaladas (Niri, GNOME…) y recuerda la última elegida; permite
  prestar el equipo y entrar en GNOME sin GDM. Se instala con `sudo ./setup-greeter.sh`
  (reversible con `--disable`).
- **Modo lectura** — botón en la barra (`󰌵`) que cicla entre **apagado** → **luz cálida**
  (gamma con azul reducido) → **blanco y negro** (desaturación nativa de niri vía
  `layer-rule`, en GPU) → apagado.
- **Bandeja del sistema** — StatusNotifierItem por D-Bus (zbus), con iconos del tema o
  `IconPixmap`. Si la app exporta un menú **DBusMenu** (`com.canonical.dbusmenu`, como
  Discord, Steam…), el clic abre ese menú en un popup propio: etiquetas, iconos,
  separadores, elementos deshabilitados, checks (activar/desactivar) y submenús navegables
  (con fila «atrás»). Si no tiene menú, se usan `Activate` / `ContextMenu` del protocolo SNI.
- **Control por IPC** — `happy-shell launcher|power|calendar|network|reading|lock|brightness-up|brightness-down|close`
  para atajos del compositor, y notificaciones, volumen, red, bluetooth y MPRIS sin scripts
  externos.
- **Ligero** — sin GPU para la barra, sin daemons extra: audio nativo sobre el socket de
  **PipeWire-Pulse** (sin `pactl subscribe`) y red nativa por **D-Bus** (sin `nmcli` ni
  `nm-applet`), ~15–19 MB en total.
- **Configurable** — un `config.kdl` con paleta derivada de **un solo acento**, tipografía,
  tamaños, colores, módulos, formatos, iconos y acciones por widget.

![Launcher de happy-shell](docs/launcher.png)

## Requisitos

### Para compilar

- Linux x86_64/arm64 con Rust estable (edición 2024; probado con 1.100) — [rustup.rs](https://rustup.rs)
- `pkg-config` y cabeceras de `libxkbcommon`:

```sh
sudo apt install build-essential pkg-config libxkbcommon-dev
```

### Para ejecutar

- [niri](https://github.com/YaLTeR/niri) (probado en 26.04) con `wlr-layer-shell` y
  `wlr-gamma-control` (para el modo luz cálida).
- Fuentes recomendadas (si faltan se usa la fuente del sistema):
  - **Terminess Nerd Font Mono** (OFL) para el texto pixel.
  - **JetBrainsMono Nerd Font** para los iconos.

  Copia los `.ttf` en `~/.local/share/fonts/` y ejecuta `fc-cache -f` (paquete
  `fontconfig`). El instalador del greeter las copia también a
  `/usr/local/share/fonts/happy-shell`.

### Herramientas opcionales

Cada widget usa una herramienta del sistema; si falta, el widget simplemente no muestra
datos o su acción no hace nada.

| Herramienta | Uso | Paquete Debian/Ubuntu |
|---|---|---|
| `wpctl` | acciones de volumen/mute y tope del 200 % | `wireplumber` |
| `brightnessctl` | brillo: scroll en `backlight` y teclas `brightness-up/down` con OSD | `brightnessctl` |
| `playerctl` | MPRIS y botones multimedia | `playerctl` |
| `bluetoothctl` | estado y encendido de bluetooth | `bluez` |
| `rsvg-convert` | iconos SVG (bandeja y launcher) | `librsvg2-bin` |
| `kitty`, `btop` | acciones por defecto (terminal, clic derecho en cpu/ram/temp) | `kitty`, `btop` |
| `blueman-manager`, `nm-connection-editor`, `pavucontrol` | clic derecho/aplicaciones de red, bluetooth y audio | `blueman`, `network-manager-gnome`, `pavucontrol` |

El estado de **red** se consulta directamente a NetworkManager por D-Bus (basta con el
servicio `network-manager` activo; no hacen falta `nmcli` ni `nm-applet`) y el de
**audio** al socket nativo de PipeWire-Pulse (no hace falta `pactl`).

## Instalación

### Con el script (recomendado)

```sh
git clone https://github.com/FernandoObot/happy-shell.git
cd happy-shell
./install.sh
```

`install.sh`:

1. Comprueba las dependencias de compilación (`cargo`, `pkg-config`, `libxkbcommon`).
2. Compila en release con `cargo build --release --locked`.
3. Copia el binario a `~/.local/bin/happy-shell`.
4. Si no existe, crea `~/.config/happy-shell/config.kdl` con el ejemplo comentado
   (nunca sobrescribe una configuración existente).
5. Muestra las herramientas opcionales detectadas y el snippet para niri.

Opciones:

```sh
./install.sh --help
./install.sh --prefix /usr/local     # otro prefijo (el binario va a <prefix>/bin)
./install.sh --no-build              # instalar el binario ya compilado
./install.sh --no-config             # no crear la config de ejemplo
```

Asegúrate de que `~/.local/bin` esté en tu `PATH` (si usas `--prefix`, el `<prefix>/bin`
correspondiente). Para actualizar: `git pull && ./install.sh`.

### Manual

```sh
cargo build --release --locked
install -Dm755 target/release/happy-shell ~/.local/bin/happy-shell
mkdir -p ~/.config/happy-shell
cp config/config.kdl ~/.config/happy-shell/config.kdl   # opcional
```

Tests: `cargo test`.

## Integración con niri

Añade a `~/.config/niri/config.kdl`:

```kdl
// Arranca la barra con niri
spawn-at-startup "happy-shell"

// Atajos de ejemplo (el launcher también abre con el botón 󰍉 de la barra)
Mod+Return hotkey-overlay-title="Lanzador: happy-shell" { spawn "happy-shell" "launcher"; }
Mod+M hotkey-overlay-title="Energía: happy-shell" { spawn "happy-shell" "power"; }
Super+L hotkey-overlay-title="Bloqueo de pantalla: happy-shell" { spawn "happy-shell" "lock"; }

// Brillo con OSD propio (sustituye a brightnessctl directo en las teclas)
XF86MonBrightnessUp allow-when-locked=true { spawn "happy-shell" "brightness-up"; }
XF86MonBrightnessDown allow-when-locked=true { spawn "happy-shell" "brightness-down"; }

// Modo blanco y negro del botón de modo lectura (background-effect saturation 0)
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

Notas:

- Si aún tienes waybar, quita su `spawn-at-startup` (o el que lo arranque).
- Para que las notificaciones las dibuje happy-shell, detén `mako` (o quítalo del arranque).
  happy-shell toma `org.freedesktop.Notifications` automáticamente en cuanto queda libre.
- La `layer-rule` de `happy-shell-mono` es necesaria para el tercer estado del modo
  lectura (blanco y negro); sin ella ese estado no desatura nada.

## Greeter de arranque (greetd)

Sustituye a GDM por una sesión mínima de niri cuyo único cliente es
`happy-shell greeter`: misma pantalla de login (wallpaper, avatar, reloj, energía,
contraseña), autenticación delegada en `greetd` y arranque de tu sesión (por defecto
`niri-session`, o la que elijas con el selector).

Requisitos: `greetd` instalado (`sudo apt install greetd`; en Debian/Ubuntu ya crea la
cuenta `_greetd`) y el binario compilado (`./install.sh` o `cargo build --release`).
**Aviso**: al instalar `greetd` en Debian/Ubuntu el paquete puede seleccionarlo ya como
display manager y desactivar GDM; ejecuta `sudo ./setup-greeter.sh` antes de reiniciar
para dejar configurado el greeter de happy-shell.

```sh
cargo build --release          # o ./install.sh
sudo ./setup-greeter.sh        # --user fernando  --vt 7  por defecto
# reinicia para probar el greeter
```

El script es idempotente y **no reinicia tu sesión actual** (el cambio se aplica al
reiniciar):

1. Copia el binario a `/usr/local/bin/happy-shell` (el usuario greeter no puede leer
   `~/.local/bin`).
2. Añade la cuenta greeter (`_greetd`) a los grupos `video`, `render` e `input` para que
   niri pueda usar GPU y entrada.
3. Copia las fuentes **Terminess Nerd Font Mono** y **JetBrainsMono Nerd Font**
   (regular/bold) de `~/.local/share/fonts` a `/usr/local/share/fonts/happy-shell` y
   ejecuta `fc-cache`; el greeter corre como `_greetd` y no puede leer tu home. Liga
   `skwd-walld.service` solo a `niri.service` (con drop-in `PartOf=niri.service`) para que
   el fondo de skwd no se inicie en GNOME.
4. Crea `/var/lib/happy-shell` (0711 root:root, solo atravesable) y
   `/var/lib/happy-shell/greeter` (del usuario, grupo del greeter, setgid) y copia ahí
   tu wallpaper actual. **Tu sesión mantiene ese snapshot al día** cuando skwd-wall cambia
   el fondo (solo si el directorio existe; sin coste si no usas greeter) y el greeter lee de
   ahí porque tu `/home` es privado. Si el fondo es un vídeo, el snapshot lo marca como tal y
   el greeter usa el color sólido grafito.
5. Genera:
   - `/etc/greetd/niri.kdl`: sesión niri mínima (sin hotkey overlay, animaciones off,
     fondo `#1b1b1f`) que lanza `happy-shell greeter` y sale con
     `niri msg action quit --skip-confirmation` al terminar el login.
   - `/etc/greetd/happy-shell.kdl`: copia de tu `~/.config/happy-shell/config.kdl` más un
     bloque `greeter { user "…"; session "niri-session" }`. Si cambias la paleta o la config,
     vuelve a ejecutar `sudo ./setup-greeter.sh` para refrescarla.
   - `/etc/greetd/config.toml`: `[default_session]` con
     `niri -c /etc/greetd/niri.kdl` y usuario `_greetd` (guarda la original en
     `config.toml.happy-shell.bak`).
   - `/etc/polkit-1/rules.d/50-happy-shell-greeter.rules`: permite a la cuenta del greeter
     usar Suspender / Reiniciar / Apagar desde el menú de energía.
6. Activa `greetd.service`, desactiva `gdm.service` y actualiza
   `/etc/X11/default-display-manager`.

Opciones útiles:

```sh
sudo ./setup-greeter.sh --status   # ver qué hay instalado y qué display manager está activo
sudo ./setup-greeter.sh --disable   # vuelve a GDM y restaura la config de greetd
happy-shell greeter-sync        # refresca el fondo del greeter a mano desde tu sesión
```

**Red de seguridad**: si el greeter no arrancara, pulsa `Ctrl+Alt+F3`, inicia sesión en la
TTY y ejecuta `sudo ./setup-greeter.sh --disable` (o `sudo systemctl restart gdm`) y
reinicia.

Configuración del bloque `greeter`:

```kdl
greeter {
    // Cuenta que muestra el greeter; vacío = primer usuario regular de /etc/passwd.
    // user "fernando"
    // Sesión inicial por defecto: id ("niri", "gnome"), comando ("niri-session")
    // o ruta. El greeter muestra las sesiones instaladas y recuerda la última elegida.
    session "niri-session"
}
```

Detalles de implementación:

- **Protocolo greetd** (`src/greetd.rs`): JSON con prefijo de longitud u32 nativa;
  `create_session` → `auth_message` (responde a `secret`/`visible` con la contraseña y
  confirma los mensajes `info`/`error` con `null`) → `success` → `start_session`.
  Cada intento abre una conexión nueva; los errores de autenticación vuelven a la UI como
  «Contraseña incorrecta» y los errores generales como «No se pudo iniciar sesión».
- **Sin servicios**: el modo greeter no crea el socket IPC, ni la bandeja, ni el servidor de
  notificaciones, ni hilos de audio/red/bluetooth/MPRIS/niri; solo Wayland, el socket de
  greetd y un timer de 1 s para el reloj.
- **Memoria**: el fondo (wallpaper atenuado o color sólido) es una superficie
  `background` estática pintada una vez; la barra superior, el bloque central y el menú de
  energía son superficies `overlay` transparentes pequeñas con su propio pool shm (doble
  buffer automático). Un cambio de estado solo redibuja y daña esos rectángulos, no el frame
  completo; `mallopt` mantiene las asignaciones grandes en `mmap` para devolverlas al
  sistema al instante.
- **Selector de escritorio**: el greeter escanea `/usr/share/wayland-sessions`,
  `/usr/share/xsessions` y los directorios de `XDG_DATA_DIRS` (archivos `.desktop`:
  `Name`, `Exec`, `TryExec`, `DesktopNames`, ocultos/`NoDisplay`). Con más de una sesión
  aparece un botón centrado bajo el campo de contraseña con el nombre del escritorio actual
  (p. ej. `󰍹 Niri 󰓦`). Un clic (o `Tab` / `Shift+Tab`) cicla entre las sesiones
  disponibles; la elegida se guarda en
  `~/.local/state/happy-shell/greeter-session` del usuario greeter y se recuerda en el
  siguiente arranque. Al iniciar sesión se envía a greetd el `Exec` de la sesión (p. ej.
  `niri-session` o `/usr/bin/gnome-session`) junto con el entorno que normalmente exporta
  GDM: `XDG_SESSION_TYPE`, `XDG_SESSION_DESKTOP`, `XDG_CURRENT_DESKTOP` y
  `DESKTOP_SESSION`.
- **Salida limpia**: cuando greetd acepta `start_session`, el greeter hace flush del último
  frame y termina con código 0; el wrapper de niri lo detecta y sale, y greetd inicia la
  sesión del usuario.

### GNOME y otros escritorios

El greeter puede iniciar cualquier sesión instalada (en este equipo, Niri y GNOME Wayland).
Para que GNOME funcione sin GDM y sin conflictos con happy-shell:

- Se le pasan las variables de sesión de GDM (`XDG_SESSION_TYPE=wayland`,
  `XDG_CURRENT_DESKTOP=GNOME`, etc.) y se ejecuta el `Exec` de `gnome.desktop`
  (`/usr/bin/gnome-session`).
- `happy-shell` **no se ejecuta en GNOME**: solo lo arranca `spawn-at-startup` de la config
  de niri; la barra/notificaciones propias no se inician en sesiones GNOME.
- `waybar` y `mako` siguen enmascarados (no afectan a GNOME).
- `setup-greeter.sh` mueve `skwd-walld.service` de `default.target` a
  `niri.service.wants` y añade un drop-in `PartOf=niri.service`: el daemon de fondos de
  skwd solo arranca y se detiene con la sesión niri, nunca dentro de GNOME.
- Los portales XDG eligen `gnome-portals.conf` por `XDG_CURRENT_DESKTOP=GNOME`; no hay
  configuración de niri que interfiera.
- La regla polkit del greeter solo afecta a la cuenta `_greetd`, no al usuario en GNOME.

## Configuración

Se lee `$XDG_CONFIG_HOME/happy-shell/config.kdl` (o `~/.config/happy-shell/config.kdl`) si
existe; si no, se usan los valores por defecto. También puedes pasar `--config <ruta>`.

```sh
happy-shell --print-config > ~/.config/happy-shell/config.kdl
```

La config tiene cinco bloques: `palette { ... }`, `bar { ... }`,
`modules { <widget> { ... } }`, `lock { ... }` (pantalla de inicio/bloqueo) y
`greeter { ... }` (greeter de greetd).
Ejemplo completo y comentado en [`config/config.kdl`](config/config.kdl).

```kdl
palette {
    accent "#9d4edd"        // el resto del grafito (panel, texto, borde, ember...) se deriva
}

bar {
    height 30
    margin-top 8
    margin-sides 10
    font "Terminess Nerd Font Mono"
    font-size 14
    icon-font "JetBrainsMono Nerd Font"
    icon-size 15
    radius 5
    padding 10
    gap 10
    border-width 1         // borde de 1 px (0 lo desactiva)
    separator "line"       // "line" | "dot" | "none"
    modules-left "launcher" "cpu" "memory" "temperature" "tray"
    modules-center "bluetooth" "clock" "network"
    modules-right "mpris" "media-prev" "media-play" "media-next" "reading" "microphone" "volume" "backlight" "battery" "power"
    clock-format "%H:%M"
}

modules {
    cpu {
        format "cpu {gauge} {usage}%"
        gauge 6
    }
    volume {
        format "{icon} {volume}%"
        format-muted "󰖁"
        click "wpctl set-mute @DEFAULT_SINK@ toggle"
        scroll-up "wpctl set-volume -l 2.0 @DEFAULT_SINK@ 5%+"   // tope 200 %
        scroll-down "wpctl set-volume @DEFAULT_SINK@ 5%-"
    }
    // ...
}

lock {
    background "auto"     // "auto" = sigue tu wallpaper (skwd-wall, por monitor);
                          // "colors" = siempre color sólido grafito; o ruta fija PNG/JPEG
    // avatar "/ruta/a/mi-avatar.png"  // vacío = automático (AccountsService, ~/.face)
    pam-service "login"   // servicio PAM para verificar la contraseña
}

greeter {
    // user "fernando"    // vacío = primer usuario regular de /etc/passwd
    session "niri-session"
}
```

### Módulos disponibles

| Módulo | Descripción |
|---|---|
| `launcher` | botón `󰍉` que abre el launcher (`terminal` para apps de terminal) |
| `cpu`, `memory`, `temperature` | métricas de `/proc` y `/sys` con gauge de bloques (`gauge N`, 0 lo oculta); clic izquierdo: refresco inmediato; clic derecho: `btop` |
| `tray` | bandeja StatusNotifierItem (`icon-size`, `spacing`) |
| `bluetooth` | estado y toggle integrado; clic derecho: blueman |
| `clock` | reloj `strftime`; clic abre el calendario |
| `network` | wifi / ethernet / desconectado vía NetworkManager (D-Bus); clic izquierdo: popup Wi-Fi nativo (redes, contraseña, activar/desactivar, actualizar); clic derecho: `nm-connection-editor` |
| `mpris`, `media-prev`, `media-play`, `media-next` | reproductor activo y controles (iconos por reproductor, `max-length`) |
| `reading` | botón de modo lectura en 3 estados (apagado → luz cálida → blanco y negro) |
| `microphone` | mute del micrófono (estado nativo de PipeWire-Pulse); clic para alternar |
| `volume` | volumen del sink leído de PipeWire-Pulse en tiempo real (`SUBSCRIBE` nativo), mute y scroll ±5 % con tope 200 % (`wpctl -l 2.0`); OSD inferior (ámbar por encima del 100 %); clic: mute, clic derecho: pavucontrol |
| `backlight`, `battery` | brillo y batería desde `/sys`; scroll en `backlight`: ±10 % con OSD (`brightnessctl`, ámbar por encima del 60 %); batería leída de sysfs cada 1 s: OSD de baja (`warning` 20 %, ámbar), crítica (`critical` 10 %, rojo), cargador conectado (morado) y desconectado (gris si está por encima del umbral; ámbar/rojo si está bajo); tooltip con porcentaje/estado |
| `power` | menú de energía nativo (`shutdown`, `reboot`, `suspend`, `logout` configurables) |
| `workspaces` (opcional) | workspaces de niri por output; si no está en ninguna sección no se abre su IPC |

Placeholders en formatos: `{gauge}`, `{usage}`, `{used}`, `{total}`, `{percentage}`,
`{temperatureC}`, `{icon}`, `{capacity}`, `{timeTo}`, `{volume}`, `{title}`, `{artist}`,
`{player_icon}`, `{status_icon}`, `{essid}`, `{name}`, `{device_alias}`,
`{num_connections}`, `{format_source}`, `{percent}`; se admite precisión tipo `{used:0.1f}`.

Acciones por widget: `click`, `click-right`, `scroll-up`, `scroll-down`.
Una cadena vacía (`click ""`) desactiva la acción por defecto. El clic izquierdo por
defecto de `cpu`/`memory`/`temperature` hace un refresco inmediato puntual (no cambia el
ritmo normal de actualización); el clic izquierdo de `network` abre el popup Wi-Fi nativo
(por defecto) y el scroll hacia arriba de `volume` usa `wpctl set-volume -l 2.0 …` para no
pasar del 200 %.

**Tooltips**: al posar el cursor sobre un widget de la barra se muestra debajo una pequeña
etiqueta con su información (p. ej. `Brillo: 73%`, `Volumen: 130%`, `RAM: 2.0 GB / 8.0 GB
(25 %)`, `Batería: 87 % · cargando`, `Wi-Fi: Casa`). Se actualizan solos si el valor cambia
mientras el cursor sigue encima (scroll de volumen, refresco de métricas, etc.) y
desaparecen al salir de la barra o abrir un popup.

## Comandos y atajos

| Comando | Efecto |
|---|---|
| `happy-shell launcher` | abre/cierra el launcher |
| `happy-shell power` | abre/cierra el menú de energía |
| `happy-shell calendar` | abre/cierra el calendario |
| `happy-shell network` | abre/cierra el popup de red / Wi-Fi |
| `happy-shell reading` | cicla el modo lectura (apagado → luz cálida → blanco y negro) |
| `happy-shell lock` | bloquea la sesión (pantalla de inicio/bloqueo) |
| `happy-shell brightness-up` / `brightness-down` | sube/baja el brillo un 10 % y muestra el OSD |
| `happy-shell close` | cierra cualquier popup |
| `happy-shell greeter` | modo greeter (lo arranca greetd dentro de niri; usa `--config`) |
| `happy-shell greeter-sync` | copia tu wallpaper actual al snapshot del greeter |
| `happy-shell --print-config` | imprime la config de ejemplo |
| `happy-shell --config <ruta>` | usa otra config |
| `happy-shell --version` / `--help` | versión / ayuda |

Los comandos hablan con la instancia en marcha por `$XDG_RUNTIME_DIR/happy-shell.sock`.

Teclado en los popups:

- **Launcher**: escribe para filtrar, `←→↑↓` para moverte por la cuadrícula, `RePág/AvPág`,
  `Inicio/Fin`, `Enter` para abrir, `Esc` para cerrar. Rueda del ratón para desplazar.
- **Calendario**: `←`/`→` cambian de mes, `Esc` o clic en un día cierran.
- **Energía**: `↑`/`↓` eligen, `Enter` ejecuta, `Esc` cierra.
- **Red / Wi-Fi**: `↑`/`↓` eligen red, `Enter` conecta (abierta/guardada) o abre el campo
  de contraseña; escribe la contraseña y pulsa `Enter` para conectar o `Esc` para cancelar.
  Interruptor Wi-Fi y botón `Actualizar` con ratón; rueda del ratón para desplazar la lista.
- **Bloqueo / inicio de sesión**: escribe la contraseña, `Enter` o la flecha morada
  desbloquean; el botón de energía (arriba a la derecha) abre el menú de energía con
  `↑`/`↓`/`Enter`/`Esc` o clic.
- **Menú de bandeja**: clic en un icono con menú lo abre; clic en una entrada ejecuta su
  acción (`Event "clicked"`), clic en una entrada con flecha entra al submenú, `←` o
  `Retroceso` o la fila «atrás» vuelven al nivel anterior, `Esc` cierra.
- **Clic fuera**: cualquier clic fuera de un popup abierto lo cierra (sin cerrar la barra:
  puedes pulsar otro widget para cambiar de popup).

## Recursos

Medido en release con dos monitores (1440×900 + 1920×1080) y todos los widgets activos:

| Métrica | Valor |
|---|---|
| RAM en reposo (RSS, proceso barra) | ~15 MB (medido 14,9 MB) |
| Pico de RAM (VmHWM) | ~17 MB (medido 16,7 MB) |
| Subprocesos de audio/red | **0** (PipeWire-Pulse nativo + NetworkManager por D-Bus) |
| **Total shell** | **~15 MB** |
| CPU en reposo (proceso + hijos de polling) | ~2.5–3 % de un núcleo |
| Binario (stripped) | ~5.9 MB |
| Objetivo de diseño | < 50 MB |

Greeter de arranque (`happy-shell greeter`, sin barra ni servicios):

| Escenario | RSS | Detalle |
|---|---|---|
| Dos monitores + wallpaper PNG + avatar | **~25.2 MB** | 14.6 MB son buffers shm (13.5 MB de fondo + UI pequeña, incluido el botón de sesión); PSS ~18 MB |
| Un monitor pequeño (niri anidado) | ~14.5 MB | sin barra de sesión ni helpers |
| Fondo sólido (vídeo / sin snapshot) | ~1 MB menos | la superficie de fondo es color plano |

El compositor que aloja al greeter es una instancia mínima de niri (sin `--session`, sin
D-Bus, animaciones off), aparte del proceso `happy-shell greeter`.

## Estructura

```
src/
├── main.rs            # bucle de eventos (calloop + Wayland + canales + tick de 1 s)
├── app.rs             # estado Wayland: superficies, teclado/ratón, overlays, acciones, gamma, lock
├── lock.rs            # UI de inicio/bloqueo tipo GNOME (wallpaper PNG/JPEG, avatar circular, campo, energía)
├── greeter.rs         # modo `happy-shell greeter`: UI mínima por superficies layer-shell para greetd
├── greetd.rs          # cliente IPC de greetd (create_session → auth_message → start_session)
├── sessions.rs        # descubre sesiones .desktop (Niri, GNOME…) y su comando/entorno
├── wallpaper.rs       # fondo skwd-wall por monitor + snapshot legible por el greeter
├── pam.rs             # autenticación PAM vía dlopen(libpam.so.0) sin cabeceras
├── bar.rs             # layout de la barra, widgets, gauges, separadores y zonas clicables
├── popup.rs           # launcher, calendario, energía, red/Wi-Fi, toasts, bandeja y OSD
├── launcher.rs        # parseo de .desktop, filtrado y lanzamiento de apps
├── icons.rs           # iconos del tema: PNG, SVG (rsvg-convert), rutas absolutas
├── ipc.rs             # socket de control (happy-shell launcher|power|calendar|network|reading|lock|brightness-up|brightness-down|close)
├── render.rs          # renderer CPU (tiny-skia) + texto cacheado (cosmic-text) → ARGB
├── niri.rs            # cliente IPC de niri (workspaces y output enfocado)
├── config.rs          # parseo KDL y paleta grafito derivada del acento
├── state.rs           # estado de los widgets y mensajes Update
└── services/
    ├── sys.rs           # /proc y /sys: CPU, RAM, temperatura, brillo, batería
    ├── audio.rs         # protocolo nativo PipeWire-Pulse (AUTH/SUBSCRIBE) → volumen y mute
    ├── network.rs       # NetworkManager por D-Bus: estado, Wi-Fi, escaneo y conexión
    ├── bluetooth.rs     # bluetoothctl (polling con refresco bajo demanda)
    ├── mpris.rs         # playerctl (polling con refresco bajo demanda)
    ├── tray.rs          # bandeja SNI con zbus: watcher, items, iconos e interacción
    ├── notifications.rs # servidor org.freedesktop.Notifications + expiración
    └── appicons.rs      # precarga en segundo plano de los iconos del launcher
```

Dependencias principales: `smithay-client-toolkit`, `calloop`, `tiny-skia`, `cosmic-text`,
`kdl`, `niri-ipc`, `zbus`, `serde`/`serde_json`, `chrono`, `anyhow`, `zune-jpeg`,
`libloading` (PAM) y `libc`.

Archivos del greeter: `setup-greeter.sh` y las plantillas `greeter/niri.kdl.in`,
`greeter/config.toml.in` y `greeter/polkit.rules.in`.

## Roadmap

- [x] **Fase 1** — barra layer-shell multi-monitor, renderer CPU, config KDL.
- [x] **Fase 2** — widgets (CPU, RAM, temperatura, brillo, batería, red, bluetooth, volumen,
  micro, MPRIS, controles, bandeja SNI, power) y diseño grafito + acento.
- [x] **Fase 3** — popups propios con teclado y ratón: launcher en cuadrícula de iconos,
  calendario, menú de energía, notificaciones D-Bus, modo lectura en 3 estados e IPC.
- [x] **Fase 4** — script `install.sh` y documentación.
- [x] **Fase 5** — pantalla de inicio/bloqueo tipo GNOME con `ext-session-lock-v1` y PAM
  (`happy-shell lock`, `Super+L`).
- [x] **Fase 5b** — greeter de arranque real con greetd (sustituir GDM): `happy-shell greeter`,
  cliente IPC greetd, config mínima de niri, `setup-greeter.sh`, snapshot de wallpaper y
  regla polkit para el menú de energía.
- [x] **Selector de escritorios** — botón/`Tab` en el greeter para cambiar entre Niri y
  GNOME (o cualquier sesión `.desktop` instalada), con entorno de sesión tipo GDM y sin
  conflictos con happy-shell/skwd en GNOME.
- [x] **Barra interactiva** — refresco inmediato de CPU/RAM/temperatura con clic izquierdo,
  tooltips al pasar el cursor, tope de volumen al 200 % y OSD inferior de volumen/brillo
  (ámbar por encima del 100 % en volumen y del 60 % en brillo), más avisos de batería baja,
  crítica y cargador conectado/desconectado.
- [x] **Red, audio y popups nativos** — popup Wi-Fi propio con NetworkManager por D-Bus
  (sustituye a `nm-applet`), cliente nativo PipeWire-Pulse sin `pactl subscribe`, y cierre
  de cualquier popup al hacer clic fuera.
- [ ] **Ideas futuras** — más popups (volumen, bluetooth).

## Créditos

- Diseño inspirado en [yami](https://github.com/Trendorin/yami) de Trendorin (paleta grafito
  derivada de un acento, gauges de bloques, fuente pixel).
- [Terminess Nerd Font](https://github.com/termstandard/terse) y
  [JetBrainsMono Nerd Font](https://www.nerdfonts.com/) (OFL); no se incluyen en el repo.
- [rsvg-convert](https://gitlab.gnome.org/GNOME/librsvg) para rasterizar iconos SVG.

## Licencia

MIT — ver [LICENSE](LICENSE).
