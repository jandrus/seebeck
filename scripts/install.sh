#!/usr/bin/env bash
set -euo pipefail

# Seebeck Unified Installer & Interactive Configurator
# Supports Arch/CachyOS (AUR or local cargo build) and Debian/Ubuntu (signed DEB822 APT repo).
#
# Human interactive install:
#   sudo ./scripts/install.sh node
#   sudo ./scripts/install.sh monitor
#
# Agent / headless install:
#   sudo ./scripts/install.sh node --non-interactive --bind 0.0.0.0:9110 --allow-from 10.0.1.5
#   sudo ./scripts/install.sh monitor --non-interactive --admin-user admin --admin-password secret \
#     --node rig-01=http://10.0.1.11:9110

APT_REPO_URL="${SEEBECK_APT_URL:-https://seebeck-dev.github.io/seebeck}"
ROLE="${1:-}"
shift || true

NON_INTERACTIVE=0
DRY_RUN=0
ENABLE_SERVICE=1
ALLOW_FROM=""
EXTRA_SETUP_ARGS=()

usage() {
  cat <<'EOF'
Usage: install.sh <node|monitor> [options]

Options:
  --non-interactive         Run without interactive prompts (for AI agents / automation)
  --dry-run                 Print planned actions without making system changes
  --no-enable               Do not enable/start systemd unit automatically
  --allow-from <IP/CIDR>    (node) Apply UFW rule allowing node port only from monitor IP
  --bind <host:port>        Listen address passed to setup
  --interval <sec>          Sampling / poll interval passed to setup
  --admin-user <name>       (monitor) Initial admin username
  --admin-password <pass>   (monitor) Initial admin password
  --node <name=url>         (monitor, repeatable) Initial monitored node
  --telegram-token <tok>    (monitor) Telegram Bot API token
  --telegram-chat-id <id>   (monitor) Telegram Chat ID
  --help                    Show this message
EOF
}

if [[ -z "$ROLE" || "$ROLE" == "--help" || "$ROLE" == "-h" ]]; then
  usage
  exit 0
fi

if [[ "$ROLE" != "node" && "$ROLE" != "monitor" ]]; then
  echo "error: first argument must be 'node' or 'monitor' (got '$ROLE')" >&2
  exit 2
fi

while [[ $# -gt 0 ]]; do
  case "$1" in
    --non-interactive) NON_INTERACTIVE=1; EXTRA_SETUP_ARGS+=("--non-interactive"); shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    --no-enable) ENABLE_SERVICE=0; shift ;;
    --allow-from) ALLOW_FROM="$2"; EXTRA_SETUP_ARGS+=("--allow-from" "$2"); shift 2 ;;
    --bind|--interval|--admin-user|--admin-password|--node|--telegram-token|--telegram-chat-id|--hostname)
      EXTRA_SETUP_ARGS+=("$1" "$2"); shift 2 ;;
    --help|-h) usage; exit 0 ;;
    *) echo "error: unknown option '$1'" >&2; exit 2 ;;
  esac
done

run_cmd() {
  if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "[dry-run] $*"
  else
    "$@"
  fi
}

if [[ "$DRY_RUN" -eq 0 && "${EUID:-$(id -u)}" -ne 0 ]]; then
  echo "error: please run as root (e.g. sudo $0 $ROLE ...)" >&2
  exit 1
fi

PKG_NAME="seebeck-${ROLE}"
SERVICE_NAME="seebeck-${ROLE}.service"
BIN_NAME="seebeck"
if [[ "$ROLE" == "node" ]]; then
  BIN_NAME="seebeck-node"
fi

detect_distro() {
  if [[ -r /etc/os-release ]]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    local ids="${ID:-} ${ID_LIKE:-}"
    if [[ "$ids" == *"arch"* || "$ids" == *"cachyos"* || "$ids" == *"manjaro"* ]]; then
      echo "arch"
      return
    fi
    if [[ "$ids" == *"debian"* || "$ids" == *"ubuntu"* ]]; then
      echo "debian"
      return
    fi
  fi
  echo "unknown"
}

DISTRO="$(detect_distro)"
echo "==> Detected distro family: ${DISTRO} | Installing: ${PKG_NAME}"

install_debian() {
  run_cmd install -d -m 0755 /etc/apt/keyrings
  run_cmd curl -fsSL "${APT_REPO_URL}/seebeck-archive-keyring.gpg" -o /etc/apt/keyrings/seebeck.gpg
  run_cmd chmod 0644 /etc/apt/keyrings/seebeck.gpg

  if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "[dry-run] write DEB822 /etc/apt/sources.list.d/seebeck.sources"
  else
    cat > /etc/apt/sources.list.d/seebeck.sources <<EOF
Types: deb
URIs: ${APT_REPO_URL}
Suites: stable
Components: main
Signed-By: /etc/apt/keyrings/seebeck.gpg
EOF
  fi

  run_cmd apt-get update
  run_cmd env DEBIAN_FRONTEND=noninteractive apt-get install -y "${PKG_NAME}"
}

install_arch() {
  local aur_pkg="${PKG_NAME}-bin"
  local invoking_user="${SUDO_USER:-${USER:-}}"
  if [[ -n "$invoking_user" && "$invoking_user" != "root" ]] && command -v paru >/dev/null 2>&1; then
    run_cmd su - "$invoking_user" -c "paru -S --needed --noconfirm ${aur_pkg}"
  elif [[ -n "$invoking_user" && "$invoking_user" != "root" ]] && command -v yay >/dev/null 2>&1; then
    run_cmd su - "$invoking_user" -c "yay -S --needed --noconfirm ${aur_pkg}"
  elif [[ "$DRY_RUN" -eq 1 ]]; then
    echo "[dry-run] install '${aur_pkg}' via paru/yay or local makepkg -si"
  else
    echo "error: no AUR helper (paru/yay) found for non-root user. Install '${aur_pkg}' from AUR or build locally via 'makepkg -si'." >&2
    exit 1
  fi
}

case "$DISTRO" in
  debian) install_debian ;;
  arch) install_arch ;;
  *)
    echo "error: unsupported distro for automatic repo install. Build from source with 'cargo build --release --workspace'." >&2
    exit 1
    ;;
esac

echo "==> Running ${BIN_NAME} setup..."
if [[ "$NON_INTERACTIVE" -eq 1 ]]; then
  run_cmd "${BIN_NAME}" setup "${EXTRA_SETUP_ARGS[@]}"
elif [[ -r /dev/tty ]]; then
  run_cmd "${BIN_NAME}" setup "${EXTRA_SETUP_ARGS[@]}" < /dev/tty
else
  run_cmd "${BIN_NAME}" setup --non-interactive "${EXTRA_SETUP_ARGS[@]}"
fi

if [[ "$ROLE" == "node" && -n "$ALLOW_FROM" ]] && command -v ufw >/dev/null 2>&1; then
  echo "==> Restricting TCP 9110 in UFW to ${ALLOW_FROM}..."
  run_cmd ufw allow from "${ALLOW_FROM}" to any port 9110 proto tcp
fi

if [[ "$ENABLE_SERVICE" -eq 1 ]] && command -v systemctl >/dev/null 2>&1 && [[ -d /run/systemd/system ]]; then
  echo "==> Enabling and starting ${SERVICE_NAME}..."
  run_cmd systemctl daemon-reload
  run_cmd systemctl enable --now "${SERVICE_NAME}"
  run_cmd systemctl --no-pager status "${SERVICE_NAME}" || true
fi

if [[ "$ROLE" == "monitor" ]]; then
  LOCAL_IP="$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for(i=1;i<=NF;i++) if($i=="src") {print $(i+1); exit}}' || true)"
  echo "==> Seebeck Monitor ready! Open http://${LOCAL_IP:-localhost}:8080"
  echo "    Install the bundled AI agent skill with: seebeck skill install"
else
  echo "==> Seebeck Node ready! Verify with: seebeck-node doctor --json"
fi
