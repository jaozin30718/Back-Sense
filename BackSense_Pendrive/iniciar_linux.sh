#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_SRC="$SCRIPT_DIR/bin/backsense_linux"
DATA_DIR="$SCRIPT_DIR/dados"

if [[ ! -f "$BIN_SRC" ]]; then
  echo "[ERRO] Binário não encontrado em: $BIN_SRC"
  exit 1
fi

mkdir -p "$DATA_DIR"

# Copia para /tmp para funcionar mesmo quando o pendrive está montado com 'noexec' (FAT32/exFAT)
TMP_BIN="/tmp/backsense_server"
cp -f "$BIN_SRC" "$TMP_BIN"
chmod +x "$TMP_BIN"

WEB_PORT="8080"
prev=""
for arg in "$@"; do
  if [[ "$prev" == "--web-port" ]]; then
    WEB_PORT="$arg"
  fi
  prev="$arg"
done

if command -v xdg-open >/dev/null 2>&1 && [[ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]]; then
  (sleep 2 && xdg-open "http://localhost:${WEB_PORT}" >/dev/null 2>&1) &
fi

exec "$TMP_BIN" --data-dir "$DATA_DIR" "$@"

