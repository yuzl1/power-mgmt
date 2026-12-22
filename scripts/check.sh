#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

cargo fmt --all -- --check

if command -v npm >/dev/null 2>&1; then
  (
    cd web
    if [[ ! -d node_modules ]]; then
      npm ci
    fi
    npm run build
  )
else
  echo "npm not found; skipped Web UI build" >&2
fi

cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo build --locked -p powerd --features embed-web

PIO_PATH=""
if [[ -n "${PIO_BIN:-}" ]]; then
  if [[ ! -x "${PIO_BIN}" ]]; then
    echo "PIO_BIN is not executable: ${PIO_BIN}" >&2
    exit 1
  fi
  PIO_PATH="$PIO_BIN"
elif [[ -x "$ROOT/.tools/platformio/bin/pio" ]]; then
  PIO_PATH="$ROOT/.tools/platformio/bin/pio"
elif command -v pio >/dev/null 2>&1; then
  PIO_PATH="$(command -v pio)"
elif [[ -x "${HOME}/.platformio/penv/bin/pio" ]]; then
  PIO_PATH="${HOME}/.platformio/penv/bin/pio"
fi

if [[ -n "$PIO_PATH" ]]; then
  PIO_BIN="$PIO_PATH" ./firmware/esp32c3/build.sh
elif [[ "${CHECK_FIRMWARE:-0}" == "1" ]]; then
  echo "PlatformIO is required when CHECK_FIRMWARE=1" >&2
  exit 1
else
  echo "PlatformIO not found; skipped ESP32-C3 firmware build (set CHECK_FIRMWARE=1 to require it)" >&2
fi
