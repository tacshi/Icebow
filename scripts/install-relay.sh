#!/usr/bin/env sh
# One-line Linux VPS installer for alton-relay.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/tacshi/Alton/main/scripts/install-relay.sh \
#     | sudo sh -s -- relay.example.com [you@example.com]
#
# Behind an existing TLS proxy (Nginx/Caddy):
#   curl -fsSL https://raw.githubusercontent.com/tacshi/Alton/main/scripts/install-relay.sh \
#     | sudo sh -s -- --plain 127.0.0.1:8080
#
# Options:
#   --version <tag>   GitHub release tag to download (default: relay-latest)
#   --bin <path>      Install from a local alton-relay binary instead of downloading
#   --token <token>   Use a fixed relay token instead of generating one
#   --plain <addr>    Serve plain HTTP on <addr> (for use behind a TLS reverse proxy)
#   --uninstall       Stop and remove the systemd service and binary (keeps /var/lib/alton-relay)
#   --purge           With --uninstall, also delete /var/lib/alton-relay and /etc/alton-relay.env

set -eu

REPO="${ALTON_RELAY_REPO:-tacshi/Alton}"
VERSION="${ALTON_RELAY_VERSION:-relay-latest}"
BIN_PATH="/usr/local/bin/alton-relay"
DATA_DIR="/var/lib/alton-relay"
ENV_FILE="/etc/alton-relay.env"
SERVICE_FILE="/etc/systemd/system/alton-relay.service"
SERVICE_USER="alton-relay"

LOCAL_BIN=""
FIXED_TOKEN=""
PLAIN_ADDR=""
DOMAIN=""
EMAIL=""
UNINSTALL=0
PURGE=0

usage() {
    cat >&2 <<'EOF'
usage: install-relay.sh [options] <domain> [<email>]
       install-relay.sh [options] --plain <address>
       install-relay.sh --uninstall [--purge]

options:
  --version <tag>   GitHub release tag to download (default: relay-latest)
  --bin <path>      Install from a local alton-relay binary instead of downloading
  --token <token>   Set a fixed ALTON_RELAY_TOKEN in /etc/alton-relay.env
  --plain <addr>    Serve plain HTTP at <addr> (behind a reverse proxy that ends TLS)
  --uninstall       Remove systemd service and /usr/local/bin/alton-relay
  --purge           With --uninstall, also remove /var/lib/alton-relay and /etc/alton-relay.env
EOF
}

say() {
    printf 'alton-relay: %s\n' "$*"
}

warn() {
    printf 'alton-relay: warning: %s\n' "$*" >&2
}

die() {
    printf 'alton-relay: error: %s\n' "$*" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || die "--version requires a value"
            VERSION="$2"
            shift 2
            ;;
        --bin)
            [ "$#" -ge 2 ] || die "--bin requires a file path"
            LOCAL_BIN="$2"
            shift 2
            ;;
        --token)
            [ "$#" -ge 2 ] || die "--token requires a value"
            FIXED_TOKEN="$2"
            shift 2
            ;;
        --plain)
            [ "$#" -ge 2 ] || die "--plain requires an address (e.g. 127.0.0.1:8080)"
            PLAIN_ADDR="$2"
            shift 2
            ;;
        --uninstall)
            UNINSTALL=1
            shift
            ;;
        --purge)
            PURGE=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        --)
            shift
            break
            ;;
        -*)
            die "unknown option: $1"
            ;;
        *)
            if [ -z "$DOMAIN" ]; then
                DOMAIN="$1"
            elif [ -z "$EMAIL" ]; then
                EMAIL="$1"
            else
                die "unexpected extra argument: $1"
            fi
            shift
            ;;
    esac
done

[ "$(uname -s)" = "Linux" ] || die "this installer is for Linux servers (detected: $(uname -s))"
[ "$(id -u)" -eq 0 ] || die "please run as root (for example with sudo)"

if [ "$UNINSTALL" -eq 1 ]; then
    if command -v systemctl >/dev/null 2>&1; then
        systemctl disable --now alton-relay >/dev/null 2>&1 || true
    fi
    rm -f "$SERVICE_FILE" "$BIN_PATH"
    if command -v systemctl >/dev/null 2>&1; then
        systemctl daemon-reload >/dev/null 2>&1 || true
    fi
    if [ "$PURGE" -eq 1 ]; then
        rm -rf "$DATA_DIR" "$ENV_FILE"
        say "uninstalled alton-relay and purged $DATA_DIR"
    else
        say "uninstalled alton-relay (kept $DATA_DIR; re-run with --purge to delete it)"
    fi
    exit 0
fi

if [ -n "$PLAIN_ADDR" ] && [ -n "$DOMAIN" ]; then
    die "use either <domain> or --plain <address>, not both"
fi
if [ -z "$PLAIN_ADDR" ] && [ -z "$DOMAIN" ]; then
    usage
    exit 2
fi

if [ -n "$DOMAIN" ]; then
    case "$DOMAIN" in
        *.* ) ;;
        * ) die "domain must be a fully qualified hostname (for example relay.example.com)" ;;
    esac
fi

if [ -n "$EMAIL" ]; then
    case "$EMAIL" in
        *@* ) ;;
        * ) die "contact email must contain '@': $EMAIL" ;;
    esac
fi

if [ -n "$FIXED_TOKEN" ]; then
    case "$FIXED_TOKEN" in
        invite_* ) die "--token cannot start with invite_" ;;
        *"@"*|*"/"*|*" "*|*"	"* ) die "--token cannot contain '@', '/', or whitespace" ;;
    esac
fi

detect_arch() {
    case "$(uname -m)" in
        x86_64|amd64) echo "amd64" ;;
        aarch64|arm64) echo "arm64" ;;
        *) die "unsupported CPU architecture: $(uname -m) (supported: x86_64, aarch64)" ;;
    esac
}

download_file() {
    url="$1"
    out="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$url" -o "$out"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$out" "$url"
    else
        die "curl or wget is required to download alton-relay"
    fi
}

preflight_named() {
    if command -v getent >/dev/null 2>&1; then
        resolved="$(getent ahosts "$DOMAIN" 2>/dev/null | awk '{print $1}' | sort -u || true)"
        if [ -z "$resolved" ]; then
            warn "$DOMAIN does not resolve in DNS yet. Point an A/AAAA record at this server (DNS only, not proxied)."
        else
            say "DNS for $DOMAIN resolves to: $(printf '%s' "$resolved" | tr '\n' ' ')"
        fi
    fi

    if command -v ss >/dev/null 2>&1; then
        for port in 80 443; do
            busy="$(ss -tlnp "sport = :$port" 2>/dev/null | awk 'NR>1 && $0 !~ /alton-relay/ {print}' || true)"
            if [ -n "$busy" ]; then
                warn "TCP port $port appears to be in use by another process. Stop it first or re-run with --plain 127.0.0.1:8080 behind your proxy."
            fi
        done
    fi
}

install_binary() {
    if [ -n "$LOCAL_BIN" ]; then
        [ -f "$LOCAL_BIN" ] || die "binary not found: $LOCAL_BIN"
        install -m 0755 "$LOCAL_BIN" "$BIN_PATH"
        say "installed $BIN_PATH from $LOCAL_BIN"
        return
    fi

    arch="$(detect_arch)"
    asset="alton-relay-linux-${arch}"
    base_url="https://github.com/${REPO}/releases/download/${VERSION}"
    tmp_dir="$(mktemp -d)"
    trap 'rm -rf "$tmp_dir"' EXIT

    say "downloading ${asset} (${VERSION})..."
    if ! download_file "${base_url}/${asset}" "${tmp_dir}/${asset}"; then
        die "could not download ${base_url}/${asset}. Check that release '${VERSION}' exists on github.com/${REPO}, or pass --bin /path/to/alton-relay."
    fi

    if command -v sha256sum >/dev/null 2>&1; then
        if download_file "${base_url}/SHA256SUMS" "${tmp_dir}/SHA256SUMS" 2>/dev/null; then
            expected="$(awk -v name="$asset" '$2 == name || $2 == "*" name {print $1; exit}' "${tmp_dir}/SHA256SUMS")"
            if [ -n "$expected" ]; then
                actual="$(sha256sum "${tmp_dir}/${asset}" | awk '{print $1}')"
                [ "$actual" = "$expected" ] || die "SHA256 mismatch for ${asset} (expected ${expected}, got ${actual})"
                say "verified SHA256 checksum"
            fi
        fi
    fi

    install -m 0755 "${tmp_dir}/${asset}" "$BIN_PATH"
    rm -rf "$tmp_dir"
    trap - EXIT
}

configure_firewall() {
    if command -v ufw >/dev/null 2>&1; then
        if ufw status 2>/dev/null | grep -qi "Status: active"; then
            say "opening TCP 80, TCP 443, and UDP 7842 in ufw..."
            ufw allow 80/tcp >/dev/null
            ufw allow 443/tcp >/dev/null
            ufw allow 7842/udp >/dev/null
        fi
    elif command -v firewall-cmd >/dev/null 2>&1; then
        if firewall-cmd --state >/dev/null 2>&1; then
            say "opening TCP 80, TCP 443, and UDP 7842 in firewalld..."
            firewall-cmd --permanent --add-port=80/tcp >/dev/null
            firewall-cmd --permanent --add-port=443/tcp >/dev/null
            firewall-cmd --permanent --add-port=7842/udp >/dev/null
            firewall-cmd --reload >/dev/null
        fi
    fi
}

[ -n "$DOMAIN" ] && preflight_named
install_binary

if ! id "$SERVICE_USER" >/dev/null 2>&1; then
    useradd --system --no-create-home --shell /usr/sbin/nologin "$SERVICE_USER"
fi

mkdir -p "$DATA_DIR"
chown "$SERVICE_USER:$SERVICE_USER" "$DATA_DIR"
chmod 700 "$DATA_DIR"

if [ -n "$FIXED_TOKEN" ]; then
    umask 077
    printf 'ALTON_RELAY_TOKEN=%s\n' "$FIXED_TOKEN" > "$ENV_FILE"
    chown root:"$SERVICE_USER" "$ENV_FILE"
    chmod 640 "$ENV_FILE"
fi

if [ -n "$PLAIN_ADDR" ]; then
    EXEC_ARGS="--plain ${PLAIN_ADDR}"
else
    EXEC_ARGS="${DOMAIN}"
    if [ -n "$EMAIL" ]; then
        EXEC_ARGS="${EXEC_ARGS} ${EMAIL}"
    fi
fi

cat > "$SERVICE_FILE" <<EOF
[Unit]
Description=Alton Relay Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=${SERVICE_USER}
Group=${SERVICE_USER}
Environment=ALTON_RELAY_HOME=${DATA_DIR}
EnvironmentFile=-${ENV_FILE}
ExecStart=${BIN_PATH} ${EXEC_ARGS}
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=${DATA_DIR}
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF

[ -n "$DOMAIN" ] && configure_firewall

command -v systemctl >/dev/null 2>&1 || die "systemd is required to manage the service"
systemctl daemon-reload
systemctl enable alton-relay >/dev/null 2>&1
systemctl restart alton-relay

sleep 2
if ! systemctl is-active --quiet alton-relay; then
    warn "alton-relay failed to stay running. Recent logs:"
    journalctl -u alton-relay -n 30 --no-pager >&2 || true
    exit 1
fi

if [ -f "$ENV_FILE" ]; then
    # shellcheck disable=SC1090
    . "$ENV_FILE"
    export ALTON_RELAY_TOKEN
fi

if [ -n "$PLAIN_ADDR" ]; then
    RELAY_ADDR="$(ALTON_RELAY_HOME="$DATA_DIR" "$BIN_PATH" --print-address --plain "$PLAIN_ADDR")"
    PLAIN_TOKEN="${RELAY_ADDR#http://}"
    PLAIN_TOKEN="${PLAIN_TOKEN%%@*}"
    printf '\n'
    say "running behind proxy on ${PLAIN_ADDR}."
    say "point your TLS proxy at http://${PLAIN_ADDR} (with WebSocket upgrade headers), then paste:"
    printf '\n  https://%s@<your-proxy-domain>\n\n' "$PLAIN_TOKEN"
else
    RELAY_ADDR="$(ALTON_RELAY_HOME="$DATA_DIR" "$BIN_PATH" --print-address "$DOMAIN")"
    printf '\n'
    say "running and enabled on boot."
    say "paste this address into Alton -> Settings -> Network -> Through a relay of your own:"
    printf '\n  %s\n\n' "$RELAY_ADDR"
    say "or run on each host:"
    printf '  altond relay %s\n\n' "$RELAY_ADDR"
fi
