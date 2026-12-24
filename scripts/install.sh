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
#   --listen ADDR     Public listen address, such as
#                     0.0.0.0:8000 (default 127.0.0.1:8000, this machine only).
#   --domain NAME     Serve HTTPS on port 443 with a free Let's Encrypt certificate (needs
#                     certbot, DNS pointing here and port 80 free). Repeat it, or list
#                     names with commas, for one certificate covering several names.
#                     Accepts the Let's Encrypt terms. Implies --service.
#   --email ADDR      Contact address for Let's Encrypt (with --domain).
#   --tls-cert FILE --tls-key FILE
#                     Serve HTTPS on port 443 with your own PEM certificate and key.
#                     Implies --service.
#   --restart         Restart the quikcast service after installing.
#   -h, --help        Show this help.
#
# --listen, --domain and --tls-* are applied with `qc listen` and `qc tls`; the previous
# configuration is kept as quikcast.toml.bak. Run `qc setup` for a guided version.
#
# Environment: QUIKCAST_BASE_URL overrides the download location.
set -eu

BASE_URL=${QUIKCAST_BASE_URL:-https://rpstatic.streamafrica.net/quikcast}
PREFIX=/usr/local/bin
WANT_VERSION=
WITH_SERVICE=0
RESTART=0
LISTEN=
DOMAIN=
EMAIL=
TLS_CERT=
TLS_KEY=

# Colours only on a terminal; NO_COLOR=1 turns them off. ASCII symbols outside UTF-8.
if [ -t 1 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-}" != dumb ]; then
  ESC=$(printf '\033'); R="${ESC}[0m"; B="${ESC}[1m"; D="${ESC}[2m"
  RED="${ESC}[31m"; GRN="${ESC}[32m"; YLW="${ESC}[33m"; BLU="${ESC}[34m"; CYN="${ESC}[36m"
else
  R=; B=; D=; RED=; GRN=; YLW=; BLU=; CYN=
fi
case ${LC_ALL:-${LC_CTYPE:-${LANG:-}}} in
  *UTF-8*|*utf-8*|*UTF8*|*utf8*) S_OK='✔'; S_INFO='•'; S_WARN='!' ;;
  *) S_OK='+'; S_INFO='*'; S_WARN='!' ;;
esac
say() { printf '%s\n' "$*"; }
ok() { printf '  %s%s%s %s\n' "$GRN" "$S_OK" "$R" "$*"; }
info() { printf '  %s%s%s %s\n' "$CYN" "$S_INFO" "$R" "$*"; }
warn() { printf '  %s%s%s %s\n' "$YLW$B" "$S_WARN" "$R" "$*"; }
die() { printf '%serror:%s %s\n' "$RED$B" "$R" "$*" >&2; exit 1; }

banner() {
  i=0
  printf '\n'
  while IFS= read -r l; do
    case $i in 0|1) col=$BLU$B ;; *) col=$CYN$B ;; esac
    printf '  %s%s%s\n' "$col" "$l" "$R"
    i=$((i + 1))
  done <<'ART'
  ___          _  _      ____              _
 / _ \  _   _ (_)| | __ / ___|  __ _  ___ | |_
| | | || | | || || |/ /| |     / _` |/ __|| __|
| |_| || |_| || ||   < | |___ | (_| |\__ \| |_
 \__\_\ \__,_||_||_|\_\ \____| \__,_||___/ \__|
ART
  printf '  %sfast, small audio streaming%s\n\n' "$D" "$R"
}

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
  --listen ADDR     Public listen address, such as
                    0.0.0.0:8000 (default 127.0.0.1:8000, this machine only).
  --domain NAME     Serve HTTPS on port 443 with a free Let's Encrypt certificate (needs
                    certbot, DNS pointing here and port 80 free). Repeat it, or list
                    names with commas, for one certificate covering several names.
                    Accepts the Let's Encrypt terms. Implies --service.
  --email ADDR      Contact address for Let's Encrypt (with --domain).
  --tls-cert FILE --tls-key FILE
                    Serve HTTPS on port 443 with your own PEM certificate and key.
                    Implies --service.
  --restart         Restart the quikcast service after installing.
  -h, --help        Show this help.

--listen, --domain and --tls-* are applied with `qc listen` and `qc tls`; the previous
configuration is kept as quikcast.toml.bak. Run `qc setup` for a guided version.

Environment: QUIKCAST_BASE_URL overrides the download location.
USAGE
}

NARGS=$#
while [ $# -gt 0 ]; do
  case $1 in
    --version) [ $# -ge 2 ] || die "--version needs a value"; WANT_VERSION=$2; shift 2 ;;
    --service) WITH_SERVICE=1; shift ;;
    --prefix) [ $# -ge 2 ] || die "--prefix needs a value"; PREFIX=$2; shift 2 ;;
    --listen) [ $# -ge 2 ] || die "--listen needs a value"; LISTEN=$2; shift 2 ;;
    --domain) [ $# -ge 2 ] || die "--domain needs a value"; DOMAIN="$DOMAIN $(printf '%s' "$2" | tr ',' ' ')"; DOMAIN=${DOMAIN# }; shift 2 ;;
    --email) [ $# -ge 2 ] || die "--email needs a value"; EMAIL=$2; shift 2 ;;
    --tls-cert) [ $# -ge 2 ] || die "--tls-cert needs a value"; TLS_CERT=$2; shift 2 ;;
    --tls-key) [ $# -ge 2 ] || die "--tls-key needs a value"; TLS_KEY=$2; shift 2 ;;
    --restart) RESTART=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option: $1 (try --help)" ;;
  esac
done

banner

# --- Option checks -----------------------------------------------------------

if [ -n "$DOMAIN" ] && { [ -n "$TLS_CERT" ] || [ -n "$TLS_KEY" ]; }; then
  die "use either --domain or --tls-cert/--tls-key, not both."
fi
if [ -n "$TLS_CERT$TLS_KEY" ]; then
  [ -n "$TLS_CERT" ] && [ -n "$TLS_KEY" ] || die "--tls-cert and --tls-key go together."
  [ -r "$TLS_CERT" ] || die "cannot read $TLS_CERT"
  [ -r "$TLS_KEY" ] || die "cannot read $TLS_KEY"
fi
if [ -n "$DOMAIN" ]; then
  for d in $DOMAIN; do
    case $d in *[!A-Za-z0-9.-]*|.*|*.) die "'$d' is not a host name such as radio.example.com." ;; esac
  done
  command -v certbot >/dev/null 2>&1 || die "--domain needs certbot (for example: apt install certbot). Or use --tls-cert and --tls-key with your own certificate."
fi
if [ -n "$LISTEN" ]; then
  case $LISTEN in *:[0-9]*) ;; *) die "--listen must look like 0.0.0.0:8000." ;; esac
fi
[ -z "$DOMAIN$TLS_CERT" ] || WITH_SERVICE=1
[ -z "$LISTEN" ] || [ "$WITH_SERVICE" = 1 ] || die "--listen needs --service (it shapes the new service configuration)."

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
  info "Administrator access is needed to write to $PREFIX$([ "$WITH_SERVICE" = 1 ] && printf ' and set up the service')."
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
  ok "Quikcast $VERSION is already installed."
else
  info "Downloading Quikcast $VERSION ($PLATFORM)..."
  fetch "$BASE_URL/releases/$VERSION/$ARCHIVE" "$TMP/$ARCHIVE" || die "download failed."
  ACTUAL=$(sha256 "$TMP/$ARCHIVE")
  [ "$ACTUAL" = "$EXPECTED" ] || die "checksum mismatch for $ARCHIVE (expected $EXPECTED, got $ACTUAL). Nothing was installed."
  ok "Checksum verified."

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
  ok "Installed quikcast $VERSION to $PREFIX/quikcast"
fi

# --- The qc helper -----------------------------------------------------------

QC_MARK="# quikcast-qc"
# The checksum of the qc published with this script. Update it whenever scripts/qc
# changes: shasum -a 256 scripts/qc
QC_SHA256=5b203d090d9173a7b31876ec9c47ffa6d10e4be2f40cdf3179e6d7f842922458
if [ -e "$PREFIX/qc" ] && ! grep -q "^$QC_MARK" "$PREFIX/qc" 2>/dev/null; then
  warn "Skipped qc: $PREFIX/qc exists and is not the Quikcast helper."
else
  if ! fetch "$BASE_URL/qc" "$TMP/qc"; then
    warn "Could not download qc; quikcast itself is installed."
  elif [ "$(sha256 "$TMP/qc")" != "$QC_SHA256" ]; then
    warn "Skipped qc: its checksum does not match this installer. quikcast itself is installed; run the installer again in a minute."
  else
    as_root install -m 0755 "$TMP/qc" "$PREFIX/.qc.new"
    as_root mv -f "$PREFIX/.qc.new" "$PREFIX/qc"
    ok "Installed qc to $PREFIX/qc"
  fi
fi

# --- Optional systemd service ------------------------------------------------

UNIT=/etc/systemd/system/quikcast.service
CONF_DIR=/etc/quikcast

if [ "$WITH_SERVICE" = 1 ]; then
  info "Setting up the quikcast service..."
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
    # The operator console is on from the start: a dashboard for sources and listeners.
    # Its sign-in password is generated below; secure_cookie turns on with HTTPS (qc tls).
    as_root sh -c "cat >> '$CONF_DIR/quikcast.toml'" <<'EOF'

# Operator console (web dashboard). Sign in as admin with the password from: qc password
# secure_cookie follows HTTPS: qc tls switches it to true.
[console]
enabled = true
mode = "private"
username = "admin"
password_file = "secrets/ui-password"
secure_cookie = false
EOF
    if [ ! -f "$CONF_DIR/secrets/ui-password" ]; then
      as_root sh -c "umask 077; head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > '$CONF_DIR/secrets/ui-password'"
    fi
  else
    NEW_CONFIG=0
    info "Kept your existing $CONF_DIR/quikcast.toml."
  fi
  if [ ! -f "$CONF_DIR/secrets/radio-source" ]; then
    # Only the quikcast user (and root) may read the encoder password.
    as_root sh -c "umask 077; head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > '$CONF_DIR/secrets/radio-source'"
  fi
  as_root chown -R quikcast:quikcast "$CONF_DIR"
  as_root find "$CONF_DIR/secrets" -type d -exec chmod 700 {} +
  as_root find "$CONF_DIR/secrets" -type f -exec chmod 600 {} +

  if [ -e "$UNIT" ] && ! grep -q "^$QC_MARK" "$UNIT" 2>/dev/null; then
    info "Kept your existing $UNIT."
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
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
EOF
  fi

  if [ -n "$LISTEN$DOMAIN$TLS_CERT" ]; then
    QC="$PREFIX/qc"
    grep -q "^$QC_MARK" "$QC" 2>/dev/null || die "--listen, --domain and --tls-* need the qc helper, but $QC is not the Quikcast one."
    if [ -n "$LISTEN" ]; then as_root env QC_QUIET=1 "$QC" listen "$LISTEN" || die "could not set the listen address."; fi
    if [ -n "$DOMAIN" ]; then
      dargs=; for d in $DOMAIN; do dargs="$dargs --domain $d"; done
      # shellcheck disable=SC2086
      if [ -n "$EMAIL" ]; then as_root env QC_QUIET=1 "$QC" tls $dargs --email "$EMAIL" || die "HTTPS setup failed."
      else as_root env QC_QUIET=1 "$QC" tls $dargs || die "HTTPS setup failed."; fi
    elif [ -n "$TLS_CERT" ]; then
      as_root env QC_QUIET=1 "$QC" tls --cert "$TLS_CERT" --key "$TLS_KEY" || die "HTTPS setup failed."
    fi
  fi

  if as_root "$PREFIX/quikcast" --config "$CONF_DIR/quikcast.toml" --check >"$TMP/check.log" 2>&1; then
    as_root systemctl daemon-reload
    as_root systemctl enable quikcast >/dev/null 2>&1 || true
    if [ "${NEW_CONFIG:-0}" = 1 ] || [ -n "$LISTEN$DOMAIN$TLS_CERT" ] || ! as_root systemctl is-active --quiet quikcast; then
      as_root systemctl restart quikcast
      ok "Service started."
      sleep 1
      if grep -q "^$QC_MARK" "$PREFIX/qc" 2>/dev/null; then as_root "$PREFIX/qc" doctor || true; fi
    fi
  else
    cat "$TMP/check.log" >&2
    warn "The configuration did not pass --check, so the service was not started. Fix $CONF_DIR/quikcast.toml, then run: sudo systemctl enable --now quikcast"
  fi
  if [ "${NEW_CONFIG:-0}" = 1 ] && grep -q "^$QC_MARK" "$PREFIX/qc" 2>/dev/null; then
    say ""
    as_root "$PREFIX/qc" console || true
  fi
  info "Show the encoder and console passwords with: ${CYN}qc password${R}"
fi

if [ "$RESTART" = 1 ]; then
  as_root systemctl restart quikcast
  ok "Restarted quikcast."
elif command -v systemctl >/dev/null 2>&1 && systemctl is-active --quiet quikcast 2>/dev/null && [ "$WITH_SERVICE" = 0 ]; then
  warn "The quikcast service is running the old version. Apply the update with: sudo systemctl restart quikcast (this disconnects listeners)."
fi

say ""
ok "${B}All done.${R} Try:  ${CYN}quikcast --version${R}   ${CYN}qc help${R}   ${CYN}qc menu${R}"
# A plain first install on a terminal: offer the guided setup. Scripted installs
# (any option, or no terminal) never prompt.
if [ "$NARGS" -eq 0 ] && [ -z "$INSTALLED" ] && [ -x "$PREFIX/qc" ] && [ -t 1 ] && ( : </dev/tty ) 2>/dev/null; then
  say ""
  printf '  %s?%s Run the guided setup now (service, address, HTTPS)? %s(Y/n)%s ' "$CYN$B" "$R" "$D" "$R" >&2
  read -r ans </dev/tty || ans=n
  case ${ans:-y} in
    [Yy]*) "$PREFIX/qc" setup ;;
    *) info "Run  ${CYN}qc setup${R}  whenever you are ready." ;;
  esac
fi
