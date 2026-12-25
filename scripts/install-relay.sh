#!/usr/bin/env sh
# One-line Linux VPS installer for icebow-relay.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-relay.sh \
#     | sudo sh -s -- relay.example.com [you@example.com]
#
# Behind an existing TLS proxy (Nginx/Caddy):
#   curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-relay.sh \
#     | sudo sh -s -- --plain 127.0.0.1:8080
#
# Options:
#   --version <tag>   GitHub release tag to download (default: relay-latest)
#   --bin <path>      Install from a local icebow-relay binary instead of downloading
#   --token <token>   Use a fixed relay token instead of generating one
#   --plain <addr>    Serve plain HTTP on <addr> (for use behind a TLS reverse proxy)
#   --uninstall       Stop and remove the systemd service and binary (keeps /var/lib/icebow-relay)
#   --purge           With --uninstall, also delete /var/lib/icebow-relay and /etc/icebow-relay.env

set -eu

REPO="${ICEBOW_RELAY_REPO:-tacshi/Icebow}"
VERSION="${ICEBOW_RELAY_VERSION:-relay-latest}"
BIN_PATH="/usr/local/bin/icebow-relay"
DATA_DIR="/var/lib/icebow-relay"
ENV_FILE="/etc/icebow-relay.env"
SERVICE_FILE="/etc/systemd/system/icebow-relay.service"
SERVICE_USER="icebow-relay"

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
  --bin <path>      Install from a local icebow-relay binary instead of downloading
  --token <token>   Set a fixed ICEBOW_RELAY_TOKEN in /etc/icebow-relay.env
  --plain <addr>    Serve plain HTTP at <addr> (behind a reverse proxy that ends TLS)
  --uninstall       Remove systemd service and /usr/local/bin/icebow-relay
  --purge           With --uninstall, also remove /var/lib/icebow-relay and /etc/icebow-relay.env
EOF
}

say() {
    printf 'icebow-relay: %s\n' "$*"
}

warn() {
    printf 'icebow-relay: warning: %s\n' "$*" >&2
}

die() {
    printf 'icebow-relay: error: %s\n' "$*" >&2
    exit 1
}

is_valid_token() {
    val="$1"
    [ -n "$val" ] || return 1
    case "$val" in
        invite_*) return 1 ;;
    esac
    bad_tok_pat='*[!][A-Za-z0-9!()*+,.<=>^_{}~-]*'
    (
        LC_ALL=C
        export LC_ALL
        case "$val" in
            # shellcheck disable=SC2254 # a pattern, meant to match as one
            $bad_tok_pat) exit 1 ;;
        esac
    )
}

is_valid_domain() {
    val="$1"
    [ -n "$val" ] && [ "${#val}" -le 253 ] || return 1
    (
        LC_ALL=C
        export LC_ALL
        case "$val" in
            *.*) ;;
            *) exit 1 ;;
        esac
        case "$val" in
            .*|*.|-*|*-|*..*|*.-*|*-.*|*[!A-Za-z0-9.-]*) exit 1 ;;
        esac
    )
}

is_valid_email() {
    val="$1"
    [ -n "$val" ] && [ "${#val}" -le 254 ] || return 1
    bad_email_pat='*[!A-Za-z0-9.!#%+/=?^_{}~@-]*'
    (
        LC_ALL=C
        export LC_ALL
        case "$val" in
            ?*@?*) ;;
            *) exit 1 ;;
        esac
        case "$val" in
            # shellcheck disable=SC2254 # a pattern, meant to match as one
            $bad_email_pat) exit 1 ;;
        esac
    )
}

is_valid_plain_addr() {
    val="$1"
    [ -n "$val" ] || return 1
    (
        LC_ALL=C
        export LC_ALL
        case "$val" in
            *:*) ;;
            *) exit 1 ;;
        esac
        host="${val%:*}"
        port="${val##*:}"
        [ -n "$host" ] && [ -n "$port" ] || exit 1
        case "$port" in
            *[!0-9]*) exit 1 ;;
        esac
        [ "$port" -ge 1 ] && [ "$port" -le 65535 ] || exit 1
        case "$host" in
            \[*\])
                inner="${host#\[}"
                inner="${inner%\]}"
                [ -n "$inner" ] || exit 1
                case "$inner" in
                    *[!0-9A-Fa-f:.]*) exit 1 ;;
                esac
                ;;
            *)
                case "$host" in
                    :*|*:*|*[!A-Za-z0-9._-]*) exit 1 ;;
                esac
                ;;
        esac
    )
}

is_valid_version_tag() {
    val="$1"
    [ -n "$val" ] || return 1
    (
        LC_ALL=C
        export LC_ALL
        case "$val" in
            .*|-*|*[!A-Za-z0-9._-]*) exit 1 ;;
        esac
    )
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
        systemctl disable --now icebow-relay >/dev/null 2>&1 || true
    fi
    rm -f "$SERVICE_FILE" "$BIN_PATH"
    if command -v systemctl >/dev/null 2>&1; then
        systemctl daemon-reload >/dev/null 2>&1 || true
    fi
    if [ "$PURGE" -eq 1 ]; then
        rm -rf "$DATA_DIR" "$ENV_FILE"
        say "uninstalled icebow-relay and purged $DATA_DIR"
    else
        say "uninstalled icebow-relay (kept $DATA_DIR; re-run with --purge to delete it)"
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
    is_valid_domain "$DOMAIN" || die "domain must be a valid fully qualified hostname (for example relay.example.com)"
fi

if [ -n "$EMAIL" ]; then
    is_valid_email "$EMAIL" || die "invalid contact email: $EMAIL"
fi

if [ -n "$PLAIN_ADDR" ]; then
    is_valid_plain_addr "$PLAIN_ADDR" || die "--plain must be a valid host:port (for example 127.0.0.1:8080)"
fi

if [ -n "$FIXED_TOKEN" ]; then
    case "$FIXED_TOKEN" in
        invite_*) die "--token cannot start with invite_" ;;
    esac
    is_valid_token "$FIXED_TOKEN" || die "--token must contain only ASCII graphic characters without whitespace, '@', '/', ':', '?', '#', '%', or shell quotes/operators"
fi

is_valid_version_tag "$VERSION" || die "invalid --version tag: $VERSION"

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
        die "curl or wget is required to download icebow-relay"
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
            busy="$(ss -tlnp "sport = :$port" 2>/dev/null | awk 'NR>1 && $0 !~ /icebow-relay/ {print}' || true)"
            if [ -n "$busy" ]; then
                warn "TCP port $port appears to be in use by another process. Stop it first or re-run with --plain 127.0.0.1:8080 behind your proxy."
            fi
        done
    fi
}

compute_sha256() {
    file="$1"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$file" | awk '{print tolower($1)}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$file" | awk '{print tolower($1)}'
    else
        die "sha256sum or shasum is required to verify downloaded binaries"
    fi
}

is_sha256_hex() {
    val="$1"
    [ "${#val}" -eq 64 ] || return 1
    case "$val" in
        *[!0-9a-fA-F]*) return 1 ;;
    esac
    return 0
}

install_binary() {
    if [ -n "$LOCAL_BIN" ]; then
        [ -f "$LOCAL_BIN" ] || die "binary not found: $LOCAL_BIN"
        install -m 0755 "$LOCAL_BIN" "$BIN_PATH"
        say "installed $BIN_PATH from $LOCAL_BIN"
        return
    fi

    arch="$(detect_arch)"
    asset="icebow-relay-linux-${arch}"
    base_url="https://github.com/${REPO}/releases/download/${VERSION}"
    tmp_dir="$(mktemp -d)"
    trap 'rm -rf "$tmp_dir"' EXIT

    say "downloading ${asset} (${VERSION})..."
    if ! download_file "${base_url}/${asset}" "${tmp_dir}/${asset}"; then
        die "could not download ${base_url}/${asset}. Check that release '${VERSION}' exists on github.com/${REPO}, or pass --bin /path/to/icebow-relay."
    fi

    if ! download_file "${base_url}/SHA256SUMS" "${tmp_dir}/SHA256SUMS"; then
        die "could not download ${base_url}/SHA256SUMS to verify ${asset}"
    fi
    expected="$(awk -v name="$asset" '$2 == name || $2 == "*" name {print tolower($1); exit}' "${tmp_dir}/SHA256SUMS")"
    if ! is_sha256_hex "$expected"; then
        die "SHA256SUMS has no valid 64-hex SHA256 digest for ${asset}"
    fi
    actual="$(compute_sha256 "${tmp_dir}/${asset}")"
    [ "$actual" = "$expected" ] || die "SHA256 mismatch for ${asset} (expected ${expected}, got ${actual})"
    say "verified SHA256 checksum"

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
    (
        umask 077
        printf 'ICEBOW_RELAY_TOKEN=%s\n' "$FIXED_TOKEN" > "$ENV_FILE"
    )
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
Description=Icebow Relay Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=${SERVICE_USER}
Group=${SERVICE_USER}
Environment=ICEBOW_RELAY_HOME=${DATA_DIR}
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
chmod 644 "$SERVICE_FILE"

[ -n "$DOMAIN" ] && configure_firewall

command -v systemctl >/dev/null 2>&1 || die "systemd is required to manage the service"
systemctl daemon-reload
systemctl enable icebow-relay >/dev/null 2>&1
systemctl restart icebow-relay

sleep 2
if ! systemctl is-active --quiet icebow-relay; then
    warn "icebow-relay failed to stay running. Recent logs:"
    journalctl -u icebow-relay -n 30 --no-pager >&2 || true
    exit 1
fi

EFFECTIVE_TOKEN=""
if [ -n "$FIXED_TOKEN" ]; then
    EFFECTIVE_TOKEN="$FIXED_TOKEN"
elif [ -f "$ENV_FILE" ]; then
    parsed_token="$(sed -n 's/^[[:space:]]*ICEBOW_RELAY_TOKEN=//p' "$ENV_FILE" | tail -n 1 | tr -d '\r')"
    if [ -n "$parsed_token" ]; then
        is_valid_token "$parsed_token" || die "invalid ICEBOW_RELAY_TOKEN in $ENV_FILE"
        EFFECTIVE_TOKEN="$parsed_token"
    fi
fi

print_relay_address() {
    if command -v runuser >/dev/null 2>&1; then
        if [ -n "$EFFECTIVE_TOKEN" ]; then
            runuser -u "$SERVICE_USER" -- env ICEBOW_RELAY_HOME="$DATA_DIR" ICEBOW_RELAY_TOKEN="$EFFECTIVE_TOKEN" "$BIN_PATH" --print-address "$@"
        else
            runuser -u "$SERVICE_USER" -- env ICEBOW_RELAY_HOME="$DATA_DIR" "$BIN_PATH" --print-address "$@"
        fi
    elif command -v su >/dev/null 2>&1; then
        su -s /bin/sh "$SERVICE_USER" -c 'home="$1"; tok="$2"; bin="$3"; shift 3; if [ -n "$tok" ]; then ICEBOW_RELAY_HOME="$home" ICEBOW_RELAY_TOKEN="$tok" exec "$bin" --print-address "$@"; else ICEBOW_RELAY_HOME="$home" exec "$bin" --print-address "$@"; fi' sh "$DATA_DIR" "$EFFECTIVE_TOKEN" "$BIN_PATH" "$@"
    else
        if [ -n "$EFFECTIVE_TOKEN" ]; then
            ICEBOW_RELAY_HOME="$DATA_DIR" ICEBOW_RELAY_TOKEN="$EFFECTIVE_TOKEN" "$BIN_PATH" --print-address "$@"
        else
            ICEBOW_RELAY_HOME="$DATA_DIR" "$BIN_PATH" --print-address "$@"
        fi
    fi
}

if [ -n "$PLAIN_ADDR" ]; then
    RELAY_ADDR="$(print_relay_address --plain "$PLAIN_ADDR")"
    if [ -f "$DATA_DIR/token" ]; then
        chown "$SERVICE_USER:$SERVICE_USER" "$DATA_DIR/token"
        chmod 600 "$DATA_DIR/token"
    fi
    PLAIN_TOKEN="${RELAY_ADDR#http://}"
    PLAIN_TOKEN="${PLAIN_TOKEN%%@*}"
    printf '\n'
    say "running behind proxy on ${PLAIN_ADDR}."
    say "point your TLS proxy at http://${PLAIN_ADDR} (with WebSocket upgrade headers), then paste:"
    printf '\n  https://%s@<your-proxy-domain>\n\n' "$PLAIN_TOKEN"
else
    RELAY_ADDR="$(print_relay_address "$DOMAIN")"
    if [ -f "$DATA_DIR/token" ]; then
        chown "$SERVICE_USER:$SERVICE_USER" "$DATA_DIR/token"
        chmod 600 "$DATA_DIR/token"
    fi
    printf '\n'
    say "running and enabled on boot."
    say "paste this address into Icebow -> Settings -> Network -> Through a relay of your own:"
    printf '\n  %s\n\n' "$RELAY_ADDR"
    say "or run on each host:"
    printf '  icebowd relay %s\n\n' "$RELAY_ADDR"
fi
