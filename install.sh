#!/usr/bin/env bash
# happy-shell installer
# Compila (opcionalmente) e instala happy-shell en tu sistema.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/happy-shell"
INSTALL_CONFIG=1
BUILD=1

usage() {
    cat <<EOF
Uso: ./install.sh [OPCIONES]

Compila e instala happy-shell.

Opciones:
  --prefix <dir>   Directorio de instalación (por defecto: ~/.local).
                   El binario se copia en <dir>/bin/happy-shell.
  --no-build       No compilar; usa el binario ya compilado en target/release.
  --no-config      No copiar la configuración de ejemplo.
  -h, --help       Mostrar esta ayuda.

Variables de entorno:
  PREFIX           Igual que --prefix.
  CARGO            Binario de cargo a usar (por defecto: cargo).

Qué hace:
  1. Comprueba las dependencias de compilación (cargo, pkg-config, libxkbcommon).
  2. Compila en modo release: cargo build --release --locked.
  3. Copia el binario a <prefix>/bin/happy-shell.
  4. Si no existe, crea ~/.config/happy-shell/config.kdl con el ejemplo comentado.
  5. Muestra las herramientas opcionales detectadas y el snippet para niri.
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --prefix)
            PREFIX="${2:?falta el directorio para --prefix}"
            shift 2
            ;;
        --prefix=*)
            PREFIX="${1#*=}"
            shift
            ;;
        --no-build)
            BUILD=0
            shift
            ;;
        --no-config)
            INSTALL_CONFIG=0
            shift
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "happy-shell install: opción desconocida: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

CARGO_BIN="${CARGO:-cargo}"
BIN_PATH="$PREFIX/bin/happy-shell"

say() { printf '\033[1;35m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33maviso:\033[0m %s\n' "$*" >&2; }

# ---------------------------------------------------------------------------
# 1. Dependencias de compilación
# ---------------------------------------------------------------------------
if [ "$BUILD" = 1 ]; then
    if ! command -v "$CARGO_BIN" >/dev/null 2>&1; then
        echo "error: no se encontró '$CARGO_BIN'. Instala Rust: https://rustup.rs" >&2
        exit 1
    fi
    if ! command -v pkg-config >/dev/null 2>&1; then
        warn "no se encontró pkg-config. En Debian/Ubuntu: sudo apt install build-essential pkg-config libxkbcommon-dev"
    elif ! pkg-config --exists xkbcommon; then
        warn "falta libxkbcommon (desarrollo). En Debian/Ubuntu: sudo apt install libxkbcommon-dev"
    fi
    say "Compilando happy-shell (release)..."
    (cd "$REPO_DIR" && "$CARGO_BIN" build --release --locked)
else
    say "Omitiendo la compilación (--no-build)."
fi

SRC_BIN="$REPO_DIR/target/release/happy-shell"
if [ ! -x "$SRC_BIN" ]; then
    echo "error: no existe $SRC_BIN. Ejecuta el script sin --no-build." >&2
    exit 1
fi

# ---------------------------------------------------------------------------
# 2. Instalar binario
# ---------------------------------------------------------------------------
say "Instalando binario en $BIN_PATH"
mkdir -p "$PREFIX/bin"
install -m 755 "$SRC_BIN" "$BIN_PATH"

# ---------------------------------------------------------------------------
# 3. Configuración de ejemplo (sin sobreescribir nunca)
# ---------------------------------------------------------------------------
if [ "$INSTALL_CONFIG" = 1 ]; then
    if [ -e "$CONFIG_DIR/config.kdl" ]; then
        say "La configuración ya existe y no se toca: $CONFIG_DIR/config.kdl"
    else
        mkdir -p "$CONFIG_DIR"
        cp "$REPO_DIR/config/config.kdl" "$CONFIG_DIR/config.kdl"
        say "Configuración de ejemplo instalada en $CONFIG_DIR/config.kdl"
    fi
fi

# ---------------------------------------------------------------------------
# 4. Avisos de PATH y herramientas opcionales
# ---------------------------------------------------------------------------
case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *) warn "$PREFIX/bin no está en tu PATH. Añádelo, por ejemplo: export PATH="$PREFIX/bin:\$PATH"" ;;
esac

say "Herramientas opcionales detectadas:"
for tool in bluetoothctl wpctl playerctl brightnessctl rsvg-convert kitty btop fc-cache greetd; do
    if command -v "$tool" >/dev/null 2>&1 || [ -x "/usr/sbin/$tool" ] || [ -x "/sbin/$tool" ]; then
        printf '    %-14s sí\n' "$tool"
    else
        printf '    %-14s no\n' "$tool"
    fi
done

cat <<EOF

$(printf '\033[1;35m==>\033[0m') happy-shell instalado en: $BIN_PATH

Para usarlo como shell en niri, añade a ~/.config/niri/config.kdl:

    spawn-at-startup "happy-shell"
    Mod+Return hotkey-overlay-title="Lanzador: happy-shell" { spawn "happy-shell" "launcher"; }
    Mod+M hotkey-overlay-title="Energía: happy-shell" { spawn "happy-shell" "power"; }
    Super+L hotkey-overlay-title="Bloqueo de pantalla: happy-shell" { spawn "happy-shell" "lock"; }

    // Brillo con OSD propio (requiere brightnessctl)
    XF86MonBrightnessUp allow-when-locked=true { spawn "happy-shell" "brightness-up"; }
    XF86MonBrightnessDown allow-when-locked=true { spawn "happy-shell" "brightness-down"; }

    // Modo blanco y negro del botón de modo lectura:
    layer-rule {
        match namespace="^happy-shell-mono\$"
        background-effect {
            xray false
            blur false
            noise 0
            saturation 0
        }
    }

Notas:
  - Para usar happy-shell como greeter de greetd (sustituir GDM):
      sudo ./setup-greeter.sh
  - Brillo: el scroll sobre el icono de brillo y las teclas XF86MonBrightness*
    usan brightnessctl (sudo apt install brightnessctl).
  - Si aún tienes waybar, quita su spawn-at-startup.
  - Para que las notificaciones las dibuje happy-shell, detén mako (o quítalo del arranque).
  - La red (Wi-Fi) y el audio son nativos: basta con NetworkManager activo y PipeWire-Pulse;
    no necesitas nm-applet ni pactl.
  - Fuentes recomendadas: Terminess Nerd Font Mono (texto) y JetBrainsMono Nerd Font (iconos).
    Copia los .ttf en ~/.local/share/fonts/ y ejecuta: fc-cache -f
EOF
