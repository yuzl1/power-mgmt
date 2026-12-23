#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
POWERD_BIN="${POWERD_BIN:-$ROOT/target/armv7-unknown-linux-musleabihf/release/powerd}"
START_SERVICE=0
INIT_SYSTEM=""

for argument in "$@"; do
  case "$argument" in
    --start)
      START_SERVICE=1
      ;;
    --help|-h)
      cat <<'EOF'
Usage: sudo ./deploy/install.sh [--start]

Environment:
  POWERD_BIN  Path to the built powerd binary
              (default: target/armv7-unknown-linux-musleabihf/release/powerd)
EOF
      exit 0
      ;;
    *)
      echo "unknown argument: $argument" >&2
      exit 2
      ;;
  esac
done

if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
  echo "install.sh must run as root" >&2
  exit 1
fi

if [[ ! -f "$POWERD_BIN" ]]; then
  echo "powerd binary not found: $POWERD_BIN" >&2
  echo "build it first with ./scripts/build-armv7.sh" >&2
  exit 1
fi

if command -v file >/dev/null 2>&1; then
  file "$POWERD_BIN"
fi

if command -v systemctl >/dev/null 2>&1 && [[ -d /run/systemd/system ]]; then
  INIT_SYSTEM=systemd
elif [[ -x /etc/init.d/rcS && -d /etc/init.d ]]; then
  INIT_SYSTEM=sysv
else
  echo "unsupported init system: expected systemd or BusyBox/SysV init" >&2
  exit 1
fi

group_exists() {
  getent group "$1" >/dev/null 2>&1 || grep -q "^$1:" /etc/group
}

ensure_group() {
  group_exists "$1" && return 0
  if command -v groupadd >/dev/null 2>&1; then
    groupadd --system "$1"
  elif command -v addgroup >/dev/null 2>&1; then
    addgroup -S "$1" >/dev/null
  else
    echo "cannot create group $1: no groupadd or addgroup" >&2
    exit 1
  fi
}

ensure_user() {
  id -u powerd >/dev/null 2>&1 && return 0
  if command -v useradd >/dev/null 2>&1; then
    if group_exists powerd; then
      useradd --system \
        --home-dir /var/lib/powerd \
        --no-create-home \
        --shell /usr/sbin/nologin \
        --gid powerd \
        powerd
    else
      useradd --system \
        --home-dir /var/lib/powerd \
        --no-create-home \
        --shell /usr/sbin/nologin \
        --user-group \
        powerd
    fi
  elif command -v adduser >/dev/null 2>&1; then
    adduser -S -D -H -h /var/lib/powerd -s /bin/false -G powerd powerd >/dev/null
  else
    echo "cannot create user powerd: no useradd or adduser" >&2
    exit 1
  fi
}

generate_password() {
  if command -v openssl >/dev/null 2>&1; then
    openssl rand -hex 24
  else
    dd if=/dev/urandom bs=24 count=1 2>/dev/null | od -An -tx1 | tr -d ' \n'
  fi
}

ensure_group gpio
ensure_group dialout
ensure_group powerd
ensure_user
POWERD_GID="$(id -g powerd)"

install -d -m 0755 /usr/local/bin
install -m 0755 "$POWERD_BIN" /usr/local/bin/powerd
install -d -m 0755 /usr/local/sbin
install -m 0755 "$ROOT/deploy/upgrade-rv1106.sh" /usr/local/sbin/powerd-upgrade
install -d -m 0750 -o root -g powerd /etc/powerd
install -d -m 0700 -o powerd -g powerd /var/lib/powerd
# The unprivileged service writes upgrade requests here for the root helper.
install -d -m 0700 -o powerd -g powerd /var/lib/powerd/update
install -d -m 0755 /usr/local/share/doc/powerd
install -m 0644 "$ROOT/README.md" /usr/local/share/doc/powerd/README.md
install -m 0644 "$ROOT/deploy/powerd.env.example" \
  /usr/local/share/doc/powerd/powerd.env.example
install -m 0644 "$ROOT/deploy/upgrade-rv1106.env.example" \
  /usr/local/share/doc/powerd/upgrade.env.example

if [[ ! -f /etc/powerd/powerd.env ]]; then
  ADMIN_PASSWORD="$(generate_password)"
  if [[ "${#ADMIN_PASSWORD}" -lt 32 ]]; then
    echo "failed to generate an administrator password" >&2
    exit 1
  fi
  OLD_UMASK="$(umask)"
  umask 077
  cat > /etc/powerd/powerd.env <<EOF
POWERD_BIND=0.0.0.0:80
POWERD_MDNS_ENABLED=true
POWERD_MDNS_HOSTNAME=powerd
POWERD_DB=/var/lib/powerd/powerd.db
POWERD_MASTER_KEY_FILE=/var/lib/powerd/master.key
POWERD_JWT_KEY_FILE=/var/lib/powerd/jwt.key
POWERD_COOKIE_SECURE=false
POWERD_ACCESS_TTL_SECS=900
POWERD_REFRESH_TTL_SECS=2592000
POWERD_LOG_FORMAT=json
RUST_LOG=powerd=info,tower_http=info,power_service=info
POWERD_ADMIN_USERNAME=admin
POWERD_ADMIN_PASSWORD=$ADMIN_PASSWORD
EOF
  cat > /root/powerd-admin-password.txt <<EOF
Power Management initial administrator credentials
username=admin
password=$ADMIN_PASSWORD

Change the password in the Web UI after first login, then delete this file.
This file is readable only by root.
EOF
  umask "$OLD_UMASK"
  chmod 0600 /etc/powerd/powerd.env /root/powerd-admin-password.txt
  chown root:root /etc/powerd/powerd.env /root/powerd-admin-password.txt
  echo "created /etc/powerd/powerd.env with a generated administrator password"
  echo "initial credentials: /root/powerd-admin-password.txt"
fi

if [[ ! -f /etc/powerd/upgrade.env ]]; then
  install -m 0600 -o root -g root \
    "$ROOT/deploy/upgrade-rv1106.env.example" /etc/powerd/upgrade.env
fi

if [[ "$INIT_SYSTEM" == "systemd" ]]; then
  install -m 0644 "$ROOT/deploy/powerd.service" /etc/systemd/system/powerd.service
  install -m 0644 "$ROOT/deploy/powerd-upgrade.service" \
    /etc/systemd/system/powerd-upgrade.service
  rm -f /etc/systemd/system/powerd-upgrade.timer
  install -m 0644 "$ROOT/deploy/99-powerd-gpio.rules" \
    /etc/udev/rules.d/99-powerd-gpio.rules
  install -d -m 0755 /etc/sysctl.d
  printf 'net.ipv4.ping_group_range = %s %s\n' "$POWERD_GID" "$POWERD_GID" \
    > /etc/sysctl.d/99-powerd-ping.conf
  chmod 0644 /etc/sysctl.d/99-powerd-ping.conf
  if command -v sysctl >/dev/null 2>&1; then
    sysctl -q -w "net.ipv4.ping_group_range=$POWERD_GID $POWERD_GID" || true
  fi
else
  install -m 0755 "$ROOT/deploy/powerd.init" /etc/init.d/powerd
  ln -sf powerd /etc/init.d/S99powerd
  install -m 0755 "$ROOT/deploy/powerd-upgrade.init" /etc/init.d/powerd-upgrade
  ln -sf powerd-upgrade /etc/init.d/S99powerd-upgrade
  if [[ -d /lib/udev/rules.d ]]; then
    RULE_DIR=/lib/udev/rules.d
  else
    RULE_DIR=/etc/udev/rules.d
  fi
  install -m 0644 "$ROOT/deploy/99-powerd-buildroot.rules" \
    "$RULE_DIR/99-powerd-buildroot.rules"
fi

if command -v udevadm >/dev/null 2>&1; then
  udevadm control --reload-rules
  udevadm trigger --subsystem-match=gpio
  udevadm trigger --subsystem-match=tty
  udevadm trigger --subsystem-match=hidraw
fi

if [[ "$INIT_SYSTEM" == "systemd" ]]; then
  systemctl daemon-reload
fi

if [[ "$START_SERVICE" -eq 1 ]]; then
  if grep -q '^POWERD_ADMIN_PASSWORD=CHANGE_ME' /etc/powerd/powerd.env; then
    echo "refusing to start with the placeholder password; edit /etc/powerd/powerd.env" >&2
    exit 1
  fi
  if [[ "$INIT_SYSTEM" == "systemd" ]]; then
    systemctl disable --now powerd-upgrade.timer 2>/dev/null || true
    systemctl enable --now powerd powerd-upgrade.service
    systemctl --no-pager --full status powerd || true
  else
    /etc/init.d/powerd start
    /etc/init.d/powerd status || true
  fi
else
  echo "installation complete"
  if [[ "$INIT_SYSTEM" == "systemd" ]]; then
    echo "next: sudo systemctl enable --now powerd powerd-upgrade.service"
    echo "initial credentials (if newly created): /root/powerd-admin-password.txt"
  else
    echo "next: /etc/init.d/powerd start"
    echo "initial credentials (if newly created): /root/powerd-admin-password.txt"
  fi
fi
