#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${TARGET:-armv7-unknown-linux-musleabihf}"
VERSION="${VERSION:-$(awk -F '"' '/^version = / {print $2; exit}' "$ROOT/Cargo.toml")}"
OUT_DIR="$ROOT/dist"

if [[ "$TARGET" != armv7-unknown-linux-* && "$TARGET" != aarch64-unknown-linux-* ]]; then
  echo "unsupported Linux target: $TARGET" >&2
  exit 1
fi

if ! command -v rustup >/dev/null 2>&1; then
  echo "rustup is required to install the target standard library" >&2
  exit 1
fi
if ! rustup target list --installed | grep -qx "$TARGET"; then
  echo "missing Rust target; run: rustup target add $TARGET" >&2
  exit 1
fi

if ! command -v npm >/dev/null 2>&1; then
  echo "npm is required to build the embedded Web UI" >&2
  exit 1
fi
(
  cd "$ROOT/web"
  if [[ ! -d node_modules ]]; then
    npm ci
  fi
  npm run build
)

if [[ "$TARGET" == armv7-unknown-linux-musleabihf ]]; then
  OUTPUT="$OUT_DIR/powerd-$VERSION-armv7-musleabihf"
else
  OUTPUT="$OUT_DIR/powerd-$VERSION-$TARGET"
fi

cd "$ROOT"
if command -v cargo-zigbuild >/dev/null 2>&1; then
  echo "building with cargo-zigbuild for $TARGET"
  cargo zigbuild --release --locked --target "$TARGET" -p powerd --features embed-web
elif command -v cross >/dev/null 2>&1; then
  echo "building with cross for $TARGET"
  cross build --release --locked --target "$TARGET" -p powerd --features embed-web
else
  ZIG_CANDIDATE=""
  if [[ -n "${ZIG_BIN:-}" ]] && command -v "$ZIG_BIN" >/dev/null 2>&1; then
    ZIG_CANDIDATE="$(command -v "$ZIG_BIN")"
  elif [[ -x "$ROOT/.tools/zigpy/ziglang/zig" ]]; then
    ZIG_CANDIDATE="$ROOT/.tools/zigpy/ziglang/zig"
  elif [[ -x "$ROOT/.tools/zig/zig" ]]; then
    ZIG_CANDIDATE="$ROOT/.tools/zig/zig"
  elif command -v zig >/dev/null 2>&1; then
    ZIG_CANDIDATE="$(command -v zig)"
  fi

  if [[ "$TARGET" == armv7-unknown-linux-musleabihf && -n "$ZIG_CANDIDATE" ]]; then
    echo "building with cargo + Zig C compiler + rust-lld for $TARGET"
    export ZIG_BIN="$ZIG_CANDIDATE"
    export CC_armv7_unknown_linux_musleabihf="$ROOT/scripts/armv7-zig-cc.sh"
    export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_LINKER="${CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_LINKER:-rust-lld}"
  else
    echo "no cargo-zigbuild/cross or Zig found; using cargo and configured linker"
  fi
  cargo build --release --locked --target "$TARGET" -p powerd --features embed-web
fi

mkdir -p "$OUT_DIR"
install -m 0755 "$ROOT/target/$TARGET/release/powerd" "$OUTPUT"
(
  cd "$OUT_DIR"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$(basename "$OUTPUT")" >"$(basename "$OUTPUT").sha256"
  else
    shasum -a 256 "$(basename "$OUTPUT")" >"$(basename "$OUTPUT").sha256"
  fi
)
echo "built: $OUTPUT"
