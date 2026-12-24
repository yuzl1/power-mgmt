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
  app    Flash only powernode.bin to the OTA slot the device boots from
         (app0 at 0x10000 or app1 at 0x150000). Preserves NVS configuration.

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
  # The bootloader runs whichever OTA slot otadata selects. Writing app0 while
  # otadata points at app1 silently leaves the old firmware running, so read
  # the selector first and flash the slot the device will actually boot.
  OTADATA_FILE="$(mktemp)"
  APP_SLOT="app0"
  APP_OFFSET=0x10000
  if "${ESPTOOL[@]}" --chip esp32c3 --port "$PORT" --baud "$BAUD" \
    read-flash 0xE000 0x2000 "$OTADATA_FILE" >/dev/null 2>&1; then
    SLOT_INFO="$("$PYTHON" - "$OTADATA_FILE" <<'PY'
import sys

data = open(sys.argv[1], "rb").read()
best = None
for index in range(2):
    entry = data[index * 0x1000:(index + 1) * 0x1000]
    if len(entry) < 4:
        continue
    seq = int.from_bytes(entry[0:4], "little")
    if seq == 0xFFFFFFFF:
        continue
    if best is None or seq > best:
        best = seq
# bootloader_utility.c: ota_seq-1 indexes app[] (ota_0, ota_1). With no valid
# selector it boots the first application partition, which is app0 here.
if best is None or best % 2 == 1:
    print("app0 0x10000")
else:
    print("app1 0x150000")
PY
)"
    read -r APP_SLOT APP_OFFSET <<<"$SLOT_INFO"
  else
    echo "warning: could not read otadata; assuming app0" >&2
  fi
  rm -f "$OTADATA_FILE"
  echo "Flashing application $DIST_DIR/powernode.bin to $APP_SLOT at $APP_OFFSET (NVS preserved)"
  "${ESPTOOL[@]}" --chip esp32c3 --port "$PORT" --baud "$BAUD" \
    --before default-reset --after hard-reset \
    write-flash --flash-mode dio --flash-freq 80m --flash-size 4MB \
    "$APP_OFFSET" "$DIST_DIR/powernode.bin"
fi
