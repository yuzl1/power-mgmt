#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
DIST_DIR="${DIST:-$SCRIPT_DIR/dist}"
MODE="${1:-}"
PORT="${2:-${PORT:-}}"
BAUD="${3:-${BAUD:-460800}}"

usage() {
  cat <<'EOF'
Usage: ./flash.sh <full|app> <serial-port> [baud-rate]

  full   Flash the merged image at 0x0. Required for first installation.
         This overwrites NVS and clears Wi-Fi/node configuration.
  app    Flash only powernode.bin at 0x10000. Preserves NVS configuration.

Environment:
  DIST         Firmware artifact directory (default: ./dist)
  ESPTOOL_BIN  Explicit esptool 5.x executable
  PORT         Serial port if not supplied as the second argument
  BAUD         Baud rate if not supplied as the third argument (default 460800)
EOF
}

case "$MODE" in
  full|app)
    ;;
  -h|--help|"")
    usage
    exit 0
    ;;
  *)
    echo "unknown mode: $MODE" >&2
    usage >&2
    exit 2
    ;;
esac

if [[ -z "$PORT" ]]; then
  echo "serial port is required" >&2
  usage >&2
  exit 2
fi

PYTHON=""
for candidate in \
  "${PYTHON_BIN:-}" \
  "$PROJECT_ROOT/.tools/platformio/bin/python" \
  "$(command -v python3 2>/dev/null || true)"; do
  if [[ -n "$candidate" && -x "$candidate" ]]; then
    PYTHON="$candidate"
    break
  fi
done
if [[ -z "$PYTHON" ]]; then
  echo "python3 is required to verify the firmware manifest." >&2
  exit 1
fi

ESPTOOL=()
if [[ -n "${ESPTOOL_BIN:-}" ]]; then
  if [[ ! -x "${ESPTOOL_BIN}" ]]; then
    echo "ESPTOOL_BIN is not executable: ${ESPTOOL_BIN}" >&2
    exit 1
  fi
  ESPTOOL=("$ESPTOOL_BIN")
elif [[ -x "$PROJECT_ROOT/.tools/platformio/bin/python" ]] &&
  "$PROJECT_ROOT/.tools/platformio/bin/python" -m esptool version >/dev/null 2>&1; then
  ESPTOOL=("$PROJECT_ROOT/.tools/platformio/bin/python" -m esptool)
elif command -v python3 >/dev/null 2>&1 &&
  python3 -m esptool version >/dev/null 2>&1; then
  ESPTOOL=(python3 -m esptool)
elif command -v esptool >/dev/null 2>&1; then
  ESPTOOL=(esptool)
else
  echo "esptool not found." >&2
  echo "Install esptool 5.x or set ESPTOOL_BIN=/path/to/esptool." >&2
  exit 1
fi

if ! "${ESPTOOL[@]}" write-flash --help >/dev/null 2>&1; then
  echo "esptool 5.x is required (write-flash is unavailable in the detected version)." >&2
  exit 1
fi

"$PYTHON" "$SCRIPT_DIR/scripts/manifest.py" verify "$DIST_DIR"

if [[ "$MODE" == "full" ]]; then
  MERGED_FILENAME="$("$PYTHON" -c '
import json
import sys

manifest = json.load(open(sys.argv[1], encoding="utf-8"))
for item in manifest.get("files", []):
    if item.get("role") == "merged":
        print(item["file"])
        break
else:
    raise SystemExit("manifest has no merged image")
' "$DIST_DIR/manifest.json")"
  echo "Flashing merged image $DIST_DIR/$MERGED_FILENAME at 0x0 (NVS will be overwritten)"
  "${ESPTOOL[@]}" --chip esp32c3 --port "$PORT" --baud "$BAUD" \
    --before default-reset --after hard-reset \
    write-flash --flash-mode dio --flash-freq 80m --flash-size 4MB \
    0x0 "$DIST_DIR/$MERGED_FILENAME"
else
  echo "Flashing application $DIST_DIR/powernode.bin at 0x10000 (NVS preserved)"
  "${ESPTOOL[@]}" --chip esp32c3 --port "$PORT" --baud "$BAUD" \
    --before default-reset --after hard-reset \
    write-flash --flash-mode dio --flash-freq 80m --flash-size 4MB \
    0x10000 "$DIST_DIR/powernode.bin"
fi
