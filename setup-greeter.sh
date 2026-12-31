#!/usr/bin/env bash
# setup-greeter.sh — instala happy-shell como greeter gráfico de greetd
# (sustituye a GDM) usando una sesión mínima de niri.
#
# Uso: sudo ./setup-greeter.sh [--user USUARIO] [--vt N]
#      sudo ./setup-greeter.sh --disable     (vuelve a GDM)
#      sudo ./setup-greeter.sh --status      (solo muestra el estado)
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HAPPY_SHELL_BIN="/usr/local/bin/happy-shell"
GREETD_DIR="/etc/greetd"
GREETD_CONFIG="$GREETD_DIR/config.toml"
GREETD_BACKUP="$GREETD_DIR/config.toml.happy-shell.bak"
NIRI_CONFIG="$GREETD_DIR/niri.kdl"
GREETER_CONFIG="$GREETD_DIR/happy-shell.kdl"
SNAPSHOT_DIR="/var/lib/happy-shell/greeter"
POLKIT_RULE="/etc/polkit-1/rules.d/50-happy-shell-greeter.rules"
DEFAULT_DM="/etc/X11/default-display-manager"
MARKER="Managed by happy-shell setup-greeter.sh"

TARGET_USER="${SUDO_USER:-}"
VT=7
ACTION=enable

say() { printf '\033[1;35m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33maviso:\033[0m %s\n' "$*" >&2; }
die() { echo "error: $*" >&2; exit 1; }

usage() {
    cat <<EOF
Uso: sudo ./setup-greeter.sh [OPCIONES]
     sudo ./setup-greeter.sh --status

Instala happy-shell como greeter de greetd con una sesión mínima de niri
(sin GDM). No reinicia el equipo: el cambio se aplica en el próximo arranque.

Opciones:
  --user <usuario>   Usuario que se muestra e inicia sesión en el greeter.
                     Por defecto: el usuario que ejecuta sudo.
  --vt <n>           Terminal virtual para greetd (por defecto: 7).
  --disable          Desactiva greetd y vuelve a activar GDM.
  --status           Muestra el estado actual sin cambiar nada.
  -h, --help         Muestra esta ayuda.

Antes de ejecutarlo compila el binario:  ./install.sh  (o cargo build --release)

Qué hace al activar:
  1. Copia el binario a $HAPPY_SHELL_BIN (lo usa también el usuario greeter).
  2. Añade la cuenta greeter a los grupos video, render e input.
  2b. Copia las fuentes Terminess y JetBrainsMono Nerd del usuario a
      /usr/local/share/fonts/happy-shell (el greeter no puede leer su home).
  2c. Liga skwd-walld.service solo a niri.service (no arranca en GNOME).
  3. Crea el snapshot de fondo en $SNAPSHOT_DIR (legible por el greeter).
  4. Genera $NIRI_CONFIG (niri mínimo), $GREETER_CONFIG (tu config +
     bloque greeter) y $GREETD_CONFIG.
  5. Instala una regla polkit para el menú de energía del greeter.
  6. Activa greetd y desactiva GDM (sin reiniciar).

Red de seguridad: si el greeter fallara, Ctrl+Alt+F3, inicia sesión en la
TTY y ejecuta:  sudo ./setup-greeter.sh --disable  y reinicia.
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --user)
            TARGET_USER="${2:?falta el usuario para --user}"
            shift 2
            ;;
        --user=*)
            TARGET_USER="${1#*=}"
            shift
            ;;
        --vt)
            VT="${2:?falta el número de VT para --vt}"
            shift 2
            ;;
        --vt=*)
            VT="${1#*=}"
            shift
            ;;
        --disable)
            ACTION=disable
            shift
            ;;
        --status)
            ACTION=status
            shift
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "setup-greeter.sh: opción desconocida: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

find_greeter_user() {
    if id _greetd >/dev/null 2>&1; then
        echo _greetd
    elif id greeter >/dev/null 2>&1; then
        echo greeter
    else
        echo ""
    fi
}

print_status() {
    local gu
    gu="$(find_greeter_user)"
    echo "Usuario destino:     ${TARGET_USER:-(desconocido)}"
    echo "Cuenta greeter:      ${gu:-(no existe)}"
    echo "Binario instalado:   $([ -x "$HAPPY_SHELL_BIN" ] && echo "$HAPPY_SHELL_BIN" || echo 'NO')"
    for f in "$NIRI_CONFIG" "$GREETER_CONFIG" "$GREETD_CONFIG" "$POLKIT_RULE"; do
        printf '  %-46s %s\n' "$f" "$([ -f "$f" ] && echo 'sí' || echo 'no')"
    done
    if [ -n "$gu" ]; then
        echo "Grupos de $gu: $(id -nG "$gu" 2>/dev/null || true)"
    fi
    echo "gdm.service:         $(systemctl is-enabled gdm.service 2>&1 || true)"
    echo "greetd.service:      $(systemctl is-enabled greetd.service 2>&1 || true)"
    echo "display-manager:     $(readlink -f /etc/systemd/system/display-manager.service 2>/dev/null || echo '-')"
    if [ -d "$SNAPSHOT_DIR" ]; then
        echo "Fondo del greeter:   $(find "$SNAPSHOT_DIR" -maxdepth 1 -name 'wp-*' 2>/dev/null | wc -l) imagen(es) en $SNAPSHOT_DIR"
    else
        echo "Fondo del greeter:   $SNAPSHOT_DIR (no existe)"
    fi
}

if [ "$ACTION" = status ]; then
    print_status
    exit 0
fi

[ "$(id -u)" -eq 0 ] || die "ejecuta el script con sudo: sudo ./setup-greeter.sh"

if [ "$ACTION" = disable ]; then
    say "Desactivando greetd y reactivando GDM..."
    systemctl disable greetd.service >/dev/null 2>&1 || true
    if systemctl list-unit-files gdm.service >/dev/null 2>&1; then
        systemctl enable gdm.service >/dev/null 2>&1 || warn "no se pudo activar gdm.service"
        [ -d "$(dirname "$DEFAULT_DM")" ] && echo /usr/sbin/gdm3 >"$DEFAULT_DM"
    else
        warn "no se encontró gdm.service; elige otro display manager manualmente"
    fi
    if [ -f "$GREETD_BACKUP" ]; then
        install -m 644 -o root -g root "$GREETD_BACKUP" "$GREETD_CONFIG"
        say "Restaurado $GREETD_CONFIG original"
    fi
    rm -f "$POLKIT_RULE" "$NIRI_CONFIG" "$GREETER_CONFIG"
    say "Listo. Reinicia para volver a GDM. (El snapshot y el binario se conservan)."
    exit 0
fi

# ---------------------------------------------------------------------------
# Activación
# ---------------------------------------------------------------------------
if ! getent passwd "$TARGET_USER" >/dev/null 2>&1; then
    die "no se indicó un usuario válido; usa --user <usuario>"
fi
TARGET_HOME="$(getent passwd "$TARGET_USER" | cut -d: -f6)"
[ -n "$TARGET_HOME" ] && [ -d "$TARGET_HOME" ] || die "no se encontró el home de $TARGET_USER"
case "$VT" in
    '' | *[!0-9]*) die "--vt debe ser un número (por ejemplo 7)" ;;
esac

NIRI_BIN="$(command -v niri || true)"
[ -n "$NIRI_BIN" ] && [ -x "$NIRI_BIN" ] || die "no se encontró niri en PATH"
command -v greetd >/dev/null 2>&1 || [ -x /usr/sbin/greetd ] || die "greetd no está instalado (sudo apt install greetd)"
[ -x "$REPO_DIR/target/release/happy-shell" ] || die "falta el binario; ejecuta antes: ./install.sh (o cargo build --release)"
[ -f "$REPO_DIR/greeter/niri.kdl.in" ] && [ -f "$REPO_DIR/greeter/config.toml.in" ] && [ -f "$REPO_DIR/greeter/polkit.rules.in" ]     || die "faltan las plantillas en $REPO_DIR/greeter/"

GREETER_USER="$(find_greeter_user)"
if [ -z "$GREETER_USER" ]; then
    GREETER_USER=greeter
    say "Creando la cuenta de sistema $GREETER_USER..."
    command -v useradd >/dev/null 2>&1 || die "falta useradd para crear la cuenta greeter"
    useradd -r -M -d /var/lib/greetd -s /usr/sbin/nologin "$GREETER_USER"
    install -d -m 755 -o "$GREETER_USER" -g "$GREETER_USER" /var/lib/greetd
fi
say "Usuario del greeter: $TARGET_USER (cuenta del greeter: $GREETER_USER)"

# 1. Binario del sistema (el greeter no puede leer ~/.local/bin del usuario).
say "Instalando binario en $HAPPY_SHELL_BIN..."
install -m 755 -o root -g root "$REPO_DIR/target/release/happy-shell" "$HAPPY_SHELL_BIN"

# 2. Permisos de GPU / entrada para el compositor del greeter.
USERMOD="$(command -v usermod || echo /usr/sbin/usermod)"
for grp in video render input; do
    if getent group "$grp" >/dev/null 2>&1; then
        "$USERMOD" -aG "$grp" "$GREETER_USER"
    fi
done
say "Cuenta $GREETER_USER en grupos: $(id -nG "$GREETER_USER")"

# 2b. Fuentes del usuario -> sistema. El greeter corre como $GREETER_USER y no
#     puede leer ~/.local/share/fonts del usuario; sin esto los iconos Nerd y la
#     fuente pixel no estarían disponibles en el login.
FONT_DEST="/usr/local/share/fonts/happy-shell"
USER_FONTS="$TARGET_HOME/.local/share/fonts"
say "Instalando fuentes del greeter en $FONT_DEST..."
install -d -m 755 -o root -g root "$FONT_DEST"
FONTS_COPIED=0
for f in \
    "$USER_FONTS/Terminess/TerminessNerdFontMono-Regular.ttf" \
    "$USER_FONTS/Terminess/TerminessNerdFontMono-Bold.ttf" \
    "$USER_FONTS/JetBrainsMonoNerdFont-Regular.ttf" \
    "$USER_FONTS/JetBrainsMonoNerdFont-Bold.ttf" \
    "$USER_FONTS/JetBrainsMonoNerd/JetBrainsMonoNerdFont-Regular.ttf" \
    "$USER_FONTS/JetBrainsMonoNerd/JetBrainsMonoNerdFont-Bold.ttf"; do
    if [ ! -f "$f" ]; then
        continue
    fi
    dest="$FONT_DEST/$(basename "$f")"
    if [ -f "$dest" ]; then
        continue
    fi
    install -m 644 -o root -g root "$f" "$dest"
    FONTS_COPIED=$((FONTS_COPIED + 1))
done
if command -v fc-cache >/dev/null 2>&1; then
    fc-cache -f "$FONT_DEST" >/dev/null 2>&1 || true
fi
if [ "$FONTS_COPIED" -eq 0 ] && [ -z "$(find "$FONT_DEST" -maxdepth 1 -name '*.ttf' 2>/dev/null)" ]; then
    warn "no se encontraron las fuentes Terminess / JetBrainsMono Nerd en $USER_FONTS;"
    warn "cópialas a /usr/local/share/fonts y ejecuta fc-cache -f si el login no muestra iconos"
fi

# 2c. skwd-walld (fondo gestionado por skwd para niri) está ligado a
#     default.target, por lo que también arrancaría dentro de GNOME y podría
#     tapar/pelear con su fondo. Lo ligamos solo a niri.service.
SKWD_UNIT="skwd-walld.service"
USER_WANTS="$TARGET_HOME/.config/systemd/user"
SKWD_OLD="$USER_WANTS/default.target.wants/$SKWD_UNIT"
SKWD_NEW_DIR="$USER_WANTS/niri.service.wants"
SKWD_NEW="$SKWD_NEW_DIR/$SKWD_UNIT"
if [ -L "$SKWD_OLD" ] || [ -e "$SKWD_OLD" ]; then
    SKWD_TARGET="$(readlink -f "$SKWD_OLD" 2>/dev/null || true)"
    if [ -n "$SKWD_TARGET" ] && [ "$SKWD_TARGET" != /dev/null ] && [ -e "$SKWD_TARGET" ]; then
        install -d -m 755 -o "$TARGET_USER" -g "$TARGET_USER" "$SKWD_NEW_DIR"
        ln -sfn "$SKWD_TARGET" "$SKWD_NEW"
        chown -h "$TARGET_USER:$TARGET_USER" "$SKWD_NEW"
    fi
    rm -f "$SKWD_OLD"
    say "skwd-walld.service ligado a niri.service (no se iniciará en GNOME)"
elif [ -L "$SKWD_NEW" ]; then
    say "skwd-walld.service ya está ligado a niri.service (no se inicia en GNOME)"
fi
# Drop-in: skwd-walld arranca y se detiene con niri.service; así no sobrevive
# al cerrar la sesión niri ni aparece en GNOME.
if [ -f /usr/lib/systemd/user/$SKWD_UNIT ] || [ -f /etc/systemd/user/$SKWD_UNIT ]; then
    SKWD_DROPIN_DIR="$USER_WANTS/skwd-walld.service.d"
    SKWD_DROPIN="$SKWD_DROPIN_DIR/10-niri-only.conf"
    install -d -m 755 -o "$TARGET_USER" -g "$TARGET_USER" "$SKWD_DROPIN_DIR"
    cat >"$SKWD_DROPIN" <<'EOF'
# Added by happy-shell setup-greeter.sh: run only together with niri.
[Unit]
PartOf=niri.service
After=niri.service
EOF
    chown "$TARGET_USER:$TARGET_USER" "$SKWD_DROPIN"
    chmod 644 "$SKWD_DROPIN"
fi

# 3. Directorio del snapshot de fondo y sincronización inicial.
#    El padre debe ser atravesable por el usuario (0711 root:root): el
#    subdirectorio pertenece al usuario con setgid al grupo del greeter, así
#    que solo el usuario y la cuenta greeter pueden entrar/leer su contenido,
#    pero la sesión del usuario puede actualizar el fondo.
say "Preparando snapshot de fondo en $SNAPSHOT_DIR..."
install -d -m 0711 -o root -g root /var/lib/happy-shell
chown root:root /var/lib/happy-shell
chmod 0711 /var/lib/happy-shell
install -d -m 2750 -o "$TARGET_USER" -g "$GREETER_USER" "$SNAPSHOT_DIR"
chown "$TARGET_USER:$GREETER_USER" "$SNAPSHOT_DIR"
chmod 2750 "$SNAPSHOT_DIR"
if [ -x /usr/sbin/runuser ]; then
    runuser -u "$TARGET_USER" -- env -u XDG_CACHE_HOME HOME="$TARGET_HOME" "$HAPPY_SHELL_BIN" greeter-sync \
        || warn "no se pudo copiar el fondo actual; el greeter usará el color sólido hasta el próximo inicio de sesión"
else
    sudo -u "$TARGET_USER" env -u XDG_CACHE_HOME HOME="$TARGET_HOME" "$HAPPY_SHELL_BIN" greeter-sync \
        || warn "no se pudo copiar el fondo actual; el greeter usará el color sólido"
fi

# 4. Configuración de niri para el greeter (validada antes de instalar).
say "Generando $NIRI_CONFIG..."
TMP="$(mktemp)"
trap 'rm -f "$TMP"' EXIT
sed -e "s|@HAPPY_SHELL_BIN@|$HAPPY_SHELL_BIN|g" \
    -e "s|@GREETER_CONFIG@|$GREETER_CONFIG|g" \
    -e "s|@NIRI_BIN@|$NIRI_BIN|g" \
    "$REPO_DIR/greeter/niri.kdl.in" >"$TMP"
if "$NIRI_BIN" validate -c "$TMP" >/dev/null 2>&1; then
    install -m 644 -o root -g root "$TMP" "$NIRI_CONFIG"
else
    "$NIRI_BIN" validate -c "$TMP" || true
    die "la configuración de niri generada no es válida"
fi

# 5. Configuración del greeter: copia de la del usuario + bloque greeter.
say "Generando $GREETER_CONFIG..."
USER_CFG="$TARGET_HOME/.config/happy-shell/config.kdl"
if [ -f "$USER_CFG" ]; then
    cat "$USER_CFG" >"$TMP"
else
    cat "$REPO_DIR/config/config.kdl" >"$TMP"
fi
if ! grep -Eq '^[[:space:]]*greeter[[:space:]]*\{' "$TMP"; then
    cat >>"$TMP" <<EOF

// Añadido por setup-greeter.sh: cuenta que muestra e inicia sesión el greeter.
greeter {
    user "$TARGET_USER"
    session "niri-session"
}
EOF
fi
install -m 644 -o root -g root "$TMP" "$GREETER_CONFIG"

# 6. Configuración de greetd (con copia de seguridad de la original).
say "Generando $GREETD_CONFIG..."
install -d -m 755 "$GREETD_DIR"
if [ -f "$GREETD_CONFIG" ] && ! grep -q "$MARKER" "$GREETD_CONFIG"; then
    if [ ! -f "$GREETD_BACKUP" ]; then
        cp -a "$GREETD_CONFIG" "$GREETD_BACKUP"
        say "Copia de seguridad: $GREETD_BACKUP"
    fi
fi
sed -e "s|@NIRI_BIN@|$NIRI_BIN|g" \
    -e "s|@NIRI_CONFIG@|$NIRI_CONFIG|g" \
    -e "s|@GREETER_USER@|$GREETER_USER|g" \
    -e "s|@VT@|$VT|g" \
    "$REPO_DIR/greeter/config.toml.in" >"$TMP"
install -m 644 -o root -g root "$TMP" "$GREETD_CONFIG"

# 7. Regla polkit para el menú de energía del greeter.
if [ -d "$(dirname "$POLKIT_RULE")" ]; then
    say "Instalando regla polkit para el menú de energía..."
    sed -e "s|@GREETER_USER@|$GREETER_USER|g" "$REPO_DIR/greeter/polkit.rules.in" >"$TMP"
    install -m 644 -o root -g root "$TMP" "$POLKIT_RULE"
else
    warn "no existe $(dirname "$POLKIT_RULE"): el menú de energía del greeter podría pedir contraseña"
fi

# 8. Seleccionar greetd como display manager (sin reiniciar la sesión actual).
say "Activando greetd y desactivando GDM..."
systemctl disable gdm.service >/dev/null 2>&1 || true
if [ -d "$(dirname "$DEFAULT_DM")" ] && [ -x /usr/sbin/greetd ]; then
    echo /usr/sbin/greetd >"$DEFAULT_DM"
fi
if ! systemctl enable greetd.service >/dev/null 2>&1; then
    warn "no se pudo activar greetd.service con systemctl enable"
fi

cat <<EOF

$(printf '\033[1;35m==>\033[0m') Greeter instalado. Se aplicará en el próximo arranque.

  - Usuario: $TARGET_USER   ·   Cuenta greeter: $GREETER_USER   ·   VT: $VT
  - Fondo: snapshot en $SNAPSHOT_DIR (se actualiza solo desde tu sesión
    cuando cambia el wallpaper de skwd; con vídeos usa el color sólido).
  - Si cambias la paleta o la config de happy-shell y quieres reflejarla en el
    login, vuelve a ejecutar: sudo ./setup-greeter.sh

  Red de seguridad: si el greeter no arrancara, pulsa Ctrl+Alt+F3, inicia
  sesión en la TTY y ejecuta:
      sudo $REPO_DIR/setup-greeter.sh --disable
  y reinicia (o reinicia GDM con: sudo systemctl restart gdm).

  (El proceso de tu sesión actual sigue con GDM hasta que reinicies.)
EOF
