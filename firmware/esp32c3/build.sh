#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
BUILD_DIR="$SCRIPT_DIR/.pio/build/esp32c3"
DIST_DIR="${DIST:-$SCRIPT_DIR/dist}"

find_pio() {
  if [[ -n "${PIO_BIN:-}" && -x "${PIO_BIN}" ]]; then
    printf '%s\n' "$PIO_BIN"
    return 0
  fi
  if [[ -x "$PROJECT_ROOT/.tools/platformio/bin/pio" ]]; then
    printf '%s\n' "$PROJECT_ROOT/.tools/platformio/bin/pio"
    return 0
  fi
  if command -v pio >/dev/null 2>&1; then
    command -v pio
    return 0
  fi
  if [[ -x "$HOME/.platformio/penv/bin/pio" ]]; then
    printf '%s\n' "$HOME/.platformio/penv/bin/pio"
    return 0
  fi
  return 1
}

if ! PIO="$(find_pio)"; then
  echo "PlatformIO not found." >&2
  echo "Install it or set PIO_BIN=/path/to/pio." >&2
  exit 1
fi

if [[ -n "${PYTHON_BIN:-}" ]]; then
  PYTHON="$PYTHON_BIN"
elif [[ -x "$PROJECT_ROOT/.tools/platformio/bin/python" ]]; then
  PYTHON="$PROJECT_ROOT/.tools/platformio/bin/python"
elif command -v python3 >/dev/null 2>&1; then
  PYTHON="$(command -v python3)"
else
  echo "python3 is required for manifest generation." >&2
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

if ! "${ESPTOOL[@]}" merge-bin --help >/dev/null 2>&1; then
  echo "esptool 5.x is required (merge-bin is unavailable in the detected version)." >&2
  exit 1
fi

VERSION="${VERSION:-$(sed -n 's/.*kFirmwareVersion = "\([^"]*\)".*/\1/p' "$SCRIPT_DIR/src/node_config.h" | head -n 1)}"
if [[ -z "$VERSION" ]]; then
  echo "Unable to determine firmware version; set VERSION explicitly." >&2
  exit 1
fi

echo "Building ESP32-C3 firmware $VERSION with $PIO"
(
  cd "$SCRIPT_DIR"
  "$PIO" run -e esp32c3
)

for artifact in bootloader.bin partitions.bin firmware.bin; do
  if [[ ! -f "$BUILD_DIR/$artifact" ]]; then
    echo "missing PlatformIO build artifact: $BUILD_DIR/$artifact" >&2
    exit 1
  fi
done

BOOT_APP0="$(find "${PLATFORMIO_CORE_DIR:-$HOME/.platformio}/packages" \
  -path '*/framework-arduinoespressif32/tools/partitions/boot_app0.bin' \
  -type f -print -quit 2>/dev/null || true)"
if [[ -z "$BOOT_APP0" || ! -f "$BOOT_APP0" ]]; then
  echo "boot_app0.bin not found in the PlatformIO Arduino framework package." >&2
  exit 1
fi

mkdir -p "$DIST_DIR"
rm -f "$DIST_DIR"/powernode-c3-4mb-*.bin
install -m 0644 "$BUILD_DIR/bootloader.bin" "$DIST_DIR/bootloader.bin"
install -m 0644 "$BUILD_DIR/partitions.bin" "$DIST_DIR/partitions.bin"
install -m 0644 "$BOOT_APP0" "$DIST_DIR/boot_app0.bin"
install -m 0644 "$BUILD_DIR/firmware.bin" "$DIST_DIR/powernode.bin"

MERGED_FILENAME="powernode-c3-4mb-$VERSION.bin"
(
  cd "$DIST_DIR"
  "${ESPTOOL[@]}" --chip esp32c3 merge-bin \
    --flash-mode dio --flash-freq 80m --flash-size 4MB \
    -o "$MERGED_FILENAME" \
    0x0 bootloader.bin \
    0x8000 partitions.bin \
    0xE000 boot_app0.bin \
    0x10000 powernode.bin
)

"$PYTHON" "$SCRIPT_DIR/scripts/manifest.py" write \
  "$DIST_DIR" "$VERSION" "$MERGED_FILENAME"
"$PYTHON" "$SCRIPT_DIR/scripts/manifest.py" verify "$DIST_DIR"

echo "Firmware artifacts written to $DIST_DIR"
echo "  app:    $DIST_DIR/powernode.bin"
echo "  merged: $DIST_DIR/$MERGED_FILENAME"
echo "  manifest: $DIST_DIR/manifest.json"
