#!/bin/sh
# Quikcast installer for Linux (x86_64 and arm64).
#
#   curl -fsSL https://rpstatic.streamafrica.net/quikcast/install.sh | sh
#   curl -fsSL https://rpstatic.streamafrica.net/quikcast/install.sh | sh -s -- --service
#
# Installs `quikcast` and the `qc` helper into /usr/local/bin. Running it again
# updates an existing install. Options:
#
#   --version X.Y.Z   Install this version instead of the latest.
#   --service         Also set up a systemd service, a quikcast user and a starter
#                     configuration in /etc/quikcast (root only; never overwrites
#                     an existing configuration).
#   --prefix DIR      Install into DIR instead of /usr/local/bin.
#   --restart         Restart the quikcast service after installing.
#   -h, --help        Show this help.
#
# Environment: QUIKCAST_BASE_URL overrides the download location.
set -eu

BASE_URL=${QUIKCAST_BASE_URL:-https://rpstatic.streamafrica.net/quikcast}
PREFIX=/usr/local/bin
WANT_VERSION=
WITH_SERVICE=0
RESTART=0

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

usage() {
  cat <<'USAGE'
Quikcast installer for Linux (x86_64 and arm64).

  curl -fsSL https://rpstatic.streamafrica.net/quikcast/install.sh | sh
  curl -fsSL https://rpstatic.streamafrica.net/quikcast/install.sh | sh -s -- --service

Installs quikcast and the qc helper into /usr/local/bin. Running it again updates
an existing install.

Options:
  --version X.Y.Z   Install this version instead of the latest.
  --service         Also set up a systemd service, a quikcast user and a starter
                    configuration in /etc/quikcast (root only; never overwrites
                    an existing configuration).
  --prefix DIR      Install into DIR instead of /usr/local/bin.
  --restart         Restart the quikcast service after installing.
  -h, --help        Show this help.

Environment: QUIKCAST_BASE_URL overrides the download location.
USAGE
}

while [ $# -gt 0 ]; do
  case $1 in
    --version) [ $# -ge 2 ] || die "--version needs a value"; WANT_VERSION=$2; shift 2 ;;
    --service) WITH_SERVICE=1; shift ;;
    --prefix) [ $# -ge 2 ] || die "--prefix needs a value"; PREFIX=$2; shift 2 ;;
    --restart) RESTART=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option: $1 (try --help)" ;;
  esac
done

# --- Environment checks ------------------------------------------------------

[ "$(uname -s)" = Linux ] || die "Quikcast supports Linux only."

case $(uname -m) in
  x86_64|amd64) PLATFORM=linux-x64 ;;
  aarch64|arm64) PLATFORM=linux-arm64 ;;
  *) die "unsupported CPU: $(uname -m) (need x86_64 or arm64)." ;;
esac

if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL --retry 3 --connect-timeout 15 -o "$2" "$1"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -q -T 15 -t 3 -O "$2" "$1"; }
else
  die "curl or wget is required."
fi
command -v tar >/dev/null 2>&1 || die "tar is required."

if command -v sha256sum >/dev/null 2>&1; then
  sha256() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then
  sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
else
  die "sha256sum or shasum is required to verify the download."
fi

glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | sed 's/^glibc //' || true)
if [ -z "$glibc" ]; then
  die "glibc not found. Quikcast needs a glibc 2.35+ distribution (such as Ubuntu 22.04 or Debian 12); Alpine/musl is not supported."
fi
oldest=$(printf '%s\n%s\n' 2.35 "$glibc" | sort -V | head -n 1)
[ "$oldest" = 2.35 ] || die "glibc $glibc is too old; Quikcast needs 2.35 or newer."

# Use sudo only when the install directory is not writable as this user.
SUDO=
as_root() { if [ -n "$SUDO" ]; then sudo "$@"; else "$@"; fi; }
need_root=0
mkdir -p "$PREFIX" 2>/dev/null || true
[ -w "$PREFIX" ] || need_root=1
[ "$WITH_SERVICE" = 1 ] && need_root=1
if [ "$need_root" = 1 ] && [ "$(id -u)" -ne 0 ]; then
  command -v sudo >/dev/null 2>&1 || die "root access is needed. Run as root, or choose a writable directory with --prefix \$HOME/.local/bin."
  SUDO=sudo
  say "Administrator access is needed to write to $PREFIX$([ "$WITH_SERVICE" = 1 ] && printf ' and set up the service')."
fi
if [ "$WITH_SERVICE" = 1 ]; then
  command -v systemctl >/dev/null 2>&1 || die "--service needs systemd (systemctl was not found)."
fi

LIB_DIR=$(dirname "$PREFIX")/lib/quikcast

# --- Locate and verify the release ------------------------------------------

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT INT TERM

if [ -n "$WANT_VERSION" ]; then
  MANIFEST_URL="$BASE_URL/releases/$WANT_VERSION/manifest.json"
else
  MANIFEST_URL="$BASE_URL/latest/manifest.json"
fi
fetch "$MANIFEST_URL" "$TMP/manifest.json" || die "could not download $MANIFEST_URL${WANT_VERSION:+ (is $WANT_VERSION a real version?)}"

flat=$(tr -d '\n' < "$TMP/manifest.json")
VERSION=$(printf '%s' "$flat" | sed -n 's/.*"version": *"\([^"]*\)".*/\1/p')
[ -n "$VERSION" ] || die "the release manifest has no version."
entry=$(printf '%s' "$flat" | grep -o '{[^{}]*"platform": *"'"$PLATFORM"'"[^{}]*}' | head -n 1 || true)
[ -n "$entry" ] || die "version $VERSION has no build for $PLATFORM."
ARCHIVE=$(printf '%s' "$entry" | sed -n 's/.*"name": *"\([^"]*\)".*/\1/p')
EXPECTED=$(printf '%s' "$entry" | sed -n 's/.*"sha256": *"\([0-9a-f]*\)".*/\1/p')
[ -n "$ARCHIVE" ] && [ -n "$EXPECTED" ] || die "the release manifest entry for $PLATFORM is incomplete."

INSTALLED=
if [ -x "$PREFIX/quikcast" ]; then
  INSTALLED=$("$PREFIX/quikcast" --version 2>/dev/null | sed 's/^quikcast //' || true)
fi

if [ "$INSTALLED" = "$VERSION" ] && [ "$WITH_SERVICE" = 0 ]; then
  say "Quikcast $VERSION is already installed."
else
  say "Downloading Quikcast $VERSION ($PLATFORM)..."
  fetch "$BASE_URL/releases/$VERSION/$ARCHIVE" "$TMP/$ARCHIVE" || die "download failed."
  ACTUAL=$(sha256 "$TMP/$ARCHIVE")
  [ "$ACTUAL" = "$EXPECTED" ] || die "checksum mismatch for $ARCHIVE (expected $EXPECTED, got $ACTUAL). Nothing was installed."
  say "Checksum verified."

  tar -xzf "$TMP/$ARCHIVE" -C "$TMP"
  PKG="$TMP/${ARCHIVE%.tar.gz}"
  [ -f "$PKG/quikcast" ] || die "the archive does not contain the quikcast binary."
  "$PKG/quikcast" --version >/dev/null 2>&1 || die "the downloaded binary does not run on this system."

  # Keep the previous binary so `qc rollback` can restore it.
  if [ -n "$INSTALLED" ] && [ "$INSTALLED" != "$VERSION" ]; then
    as_root mkdir -p "$LIB_DIR"
    as_root cp -p "$PREFIX/quikcast" "$LIB_DIR/quikcast.prev"
  fi
  # Install under a temporary name, then rename, so a running server is never
  # left with a half-written binary.
  as_root install -m 0755 "$PKG/quikcast" "$PREFIX/.quikcast.new"
  as_root mv -f "$PREFIX/.quikcast.new" "$PREFIX/quikcast"
  as_root mkdir -p "$LIB_DIR"
  if [ -f "$PKG/config/quikcast.example.toml" ]; then
    as_root cp "$PKG/config/quikcast.example.toml" "$LIB_DIR/quikcast.example.toml"
  fi
  say "Installed quikcast $VERSION to $PREFIX/quikcast"
fi

# --- The qc helper -----------------------------------------------------------

QC_MARK="# quikcast-qc"
if [ -e "$PREFIX/qc" ] && ! grep -q "^$QC_MARK" "$PREFIX/qc" 2>/dev/null; then
  say "Skipped qc: $PREFIX/qc exists and is not the Quikcast helper."
else
  if fetch "$BASE_URL/qc" "$TMP/qc" && grep -q "^$QC_MARK" "$TMP/qc"; then
    as_root install -m 0755 "$TMP/qc" "$PREFIX/.qc.new"
    as_root mv -f "$PREFIX/.qc.new" "$PREFIX/qc"
    say "Installed qc to $PREFIX/qc"
  else
    say "Could not download qc; quikcast itself is installed."
  fi
fi

# --- Optional systemd service ------------------------------------------------

UNIT=/etc/systemd/system/quikcast.service
CONF_DIR=/etc/quikcast

if [ "$WITH_SERVICE" = 1 ]; then
  say "Setting up the quikcast service..."
  if ! id quikcast >/dev/null 2>&1; then
    as_root useradd --system --no-create-home --shell /usr/sbin/nologin quikcast
  fi

  as_root mkdir -p "$CONF_DIR/secrets"
  if [ ! -f "$CONF_DIR/quikcast.toml" ]; then
    if [ -f "$LIB_DIR/quikcast.example.toml" ]; then
      as_root cp "$LIB_DIR/quikcast.example.toml" "$CONF_DIR/quikcast.toml"
    else
      as_root sh -c "printf '%s\n' '[[mounts]]' 'path = \"/radio.mp3\"' 'secret_file = \"secrets/radio-source\"' > '$CONF_DIR/quikcast.toml'"
    fi
    NEW_CONFIG=1
  else
    NEW_CONFIG=0
    say "Kept your existing $CONF_DIR/quikcast.toml."
  fi
  if [ ! -f "$CONF_DIR/secrets/radio-source" ]; then
    # Only the quikcast user (and root) may read the encoder password.
    as_root sh -c "umask 077; head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > '$CONF_DIR/secrets/radio-source'"
  fi
  as_root chown -R quikcast:quikcast "$CONF_DIR"
  as_root chmod 700 "$CONF_DIR/secrets"
  as_root chmod 600 "$CONF_DIR/secrets/"* 2>/dev/null || true

  if [ -e "$UNIT" ] && ! grep -q "^$QC_MARK" "$UNIT" 2>/dev/null; then
    say "Kept your existing $UNIT."
  else
    as_root sh -c "cat > '$UNIT'" <<EOF
$QC_MARK
[Unit]
Description=Quikcast streaming server
After=network-online.target
Wants=network-online.target

[Service]
User=quikcast
Group=quikcast
ExecStart=$PREFIX/quikcast --config $CONF_DIR/quikcast.toml
ExecReload=/bin/kill -HUP \$MAINPID
Restart=on-failure
LimitNOFILE=65536
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
EOF
  fi

  if as_root "$PREFIX/quikcast" --config "$CONF_DIR/quikcast.toml" --check >"$TMP/check.log" 2>&1; then
    as_root systemctl daemon-reload
    as_root systemctl enable quikcast >/dev/null 2>&1 || true
    if [ "${NEW_CONFIG:-0}" = 1 ] || ! as_root systemctl is-active --quiet quikcast; then
      as_root systemctl restart quikcast
      say "Service started. Stream /radio.mp3 on port 8000 (this machine only until you change listen)."
    fi
  else
    cat "$TMP/check.log" >&2
    say "The configuration did not pass --check, so the service was not started. Fix $CONF_DIR/quikcast.toml, then run: sudo systemctl enable --now quikcast"
  fi
  say "Encoder password: $CONF_DIR/secrets/radio-source"
fi

if [ "$RESTART" = 1 ]; then
  as_root systemctl restart quikcast
  say "Restarted quikcast."
elif command -v systemctl >/dev/null 2>&1 && systemctl is-active --quiet quikcast 2>/dev/null && [ "$WITH_SERVICE" = 0 ]; then
  say "The quikcast service is running the old version. Apply the update with: sudo systemctl restart quikcast (this disconnects listeners)."
fi

say ""
say "Done. Try:  quikcast --version   |   qc help"
