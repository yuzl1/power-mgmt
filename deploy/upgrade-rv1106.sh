#!/bin/sh

# Compatibility wrapper for init scripts and manual operation. The HTTPS
# download, SHA-256 verification, atomic replacement, restart, health check and
# rollback all live in `powerd self-update`, because the board BusyBox wget
# does not support HTTPS.
set -eu

CONFIG_FILE="${POWERD_UPGRADE_ENV:-/etc/powerd/upgrade.env}"
if [ -r "$CONFIG_FILE" ]; then
    set -a
    # shellcheck disable=SC1090
    . "$CONFIG_FILE"
    set +a
fi

BIN_PATH="${POWERD_BIN_PATH:-/usr/local/bin/powerd}"
exec "$BIN_PATH" self-update "${1:-run}"
