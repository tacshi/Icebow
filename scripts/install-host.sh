#!/usr/bin/env sh
# Installs Icebow's host on a Linux computer or server, for the person who runs it. No root needed.
#
#   curl -fsSL https://raw.githubusercontent.com/tacshi/Icebow/main/scripts/install-host.sh | sh
#
# Run it again to update. Options go after `sh -s --`:
#   --name <name>     What this computer is called on your devices
#   --version <tag>   The release to install (default: host-latest)
#   --from <file>     Install from a local icebow-host-linux-*.tar.gz instead of downloading one
#   --no-start        Only put the programs in place
#   --uninstall       Stop the host and remove its programs. Your sessions stay in ~/.icebow

set -eu

REPO="${ICEBOW_HOST_REPO:-tacshi/Icebow}"
VERSION="${ICEBOW_HOST_VERSION:-host-latest}"
FROM=""
NAME=""
START=1
UNINSTALL=0

usage() {
    cat <<'HELP'
usage: install-host.sh [--name <name>] [--version <tag>] [--from <file>] [--no-start]
       install-host.sh --uninstall
HELP
}

say() {
    printf 'icebow: %s\n' "$*"
}

warn() {
    printf 'icebow: warning: %s\n' "$*" >&2
}

die() {
    printf 'icebow: error: %s\n' "$*" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --name | --version | --from)
            [ "$#" -ge 2 ] || die "$1 requires a value"
            case "$1" in
                --name) NAME="$2" ;;
                --version) VERSION="$2" ;;
                --from) FROM="$2" ;;
            esac
            shift 2
            ;;
        --no-start) START=0; shift ;;
        --uninstall) UNINSTALL=1; shift ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; die "unknown option: $1" ;;
    esac
done

[ "$(uname -s)" = "Linux" ] || die "this installs the host on Linux. For a Mac or a Windows PC, get the app: https://icebow.dev"
[ -n "${HOME:-}" ] || die "HOME is not set"
[ -z "${SUDO_USER:-}" ] || die "run it as yourself, without sudo: the host works with your own agents, Git and keys"
case "$VERSION" in
    "" | .* | -* | *[!A-Za-z0-9._-]*) die "invalid --version tag: $VERSION" ;;
esac
case "$REPO" in
    /* | */ | */*/* | .* | */.* | *[!A-Za-z0-9._/-]*) die "ICEBOW_HOST_REPO is not an owner/name: $REPO" ;;
    */*) ;;
    *) die "ICEBOW_HOST_REPO is not an owner/name: $REPO" ;;
esac

PLACE="${XDG_DATA_HOME:-$HOME/.local/share}/icebow-host"
BIN="$HOME/.local/bin"
HOST="$PLACE/icebowd"

if [ "$UNINSTALL" -eq 1 ]; then
    if [ -x "$HOST" ]; then
        "$HOST" stop || warn "the host could not be stopped"
    fi
    if [ "$(readlink "$BIN/icebowd" 2>/dev/null || true)" = "$HOST" ]; then
        rm -f "$BIN/icebowd"
    fi
    rm -f "$HOST" "$PLACE/icebow-tsnet" "$PLACE/LICENSE" "$PLACE/THIRD-PARTY-NOTICES.txt"
    rm -rf "$PLACE/icebow-web" "$PLACE/.icebow-web.new" "$PLACE/.icebow-web.old"
    rmdir "$PLACE" 2>/dev/null || true
    say "removed the host. Your sessions and settings are still in ~/.icebow"
    exit 0
fi

case "$(uname -m)" in
    x86_64 | amd64) ARCH="amd64" ;;
    aarch64 | arm64) ARCH="arm64" ;;
    *) die "unsupported processor: $(uname -m) (supported: x86_64, aarch64)" ;;
esac

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$2" "$1"
    else
        die "curl or wget is needed to download the host"
    fi
}

if [ -n "$FROM" ]; then
    [ -f "$FROM" ] || die "not found: $FROM"
    PACK="$FROM"
else
    asset="icebow-host-linux-${ARCH}.tar.gz"
    base="https://github.com/${REPO}/releases/download/${VERSION}"
    PACK="$WORK/$asset"
    command -v sha256sum >/dev/null 2>&1 || die "sha256sum is needed to check the download"
    say "downloading ${asset} (${VERSION})..."
    fetch "$base/$asset" "$PACK" || die "could not download $base/$asset"
    fetch "$base/SHA256SUMS" "$WORK/SHA256SUMS" || die "could not download $base/SHA256SUMS to check it"
    expected="$(awk -v name="$asset" '$2 == name || $2 == "*" name {print tolower($1); exit}' "$WORK/SHA256SUMS")"
    actual="$(sha256sum "$PACK" | awk '{print tolower($1)}')"
    if [ -z "$expected" ] || [ "$actual" != "$expected" ]; then
        die "the download does not match its checksum. If a new release is just coming out, try again in a minute"
    fi
fi

tar -xzf "$PACK" -C "$WORK"
NEW="$WORK/icebow-host"
if [ ! -f "$NEW/icebowd" ] || [ ! -f "$NEW/icebow-tsnet" ]; then
    die "$PACK is not Icebow's host"
fi
"$NEW/icebowd" --version >/dev/null || die "the host does not run on this computer"

mkdir -p "$PLACE" "$BIN"
for file in icebowd icebow-tsnet LICENSE THIRD-PARTY-NOTICES.txt; do
    # Moved over the old one at once: a program that is running cannot be written to.
    cp "$NEW/$file" "$PLACE/.$file.new"
    mv -f "$PLACE/.$file.new" "$PLACE/$file"
done
# Icebow for browsers, which the host serves. An older package has none.
rm -rf "$PLACE/.icebow-web.new" "$PLACE/.icebow-web.old"
if [ -d "$NEW/icebow-web" ]; then
    cp -R "$NEW/icebow-web" "$PLACE/.icebow-web.new"
fi
if [ -d "$PLACE/icebow-web" ]; then
    mv "$PLACE/icebow-web" "$PLACE/.icebow-web.old"
fi
if [ -d "$PLACE/.icebow-web.new" ]; then
    mv "$PLACE/.icebow-web.new" "$PLACE/icebow-web"
fi
rm -rf "$PLACE/.icebow-web.old"
if [ -e "$BIN/icebowd" ] && [ ! -L "$BIN/icebowd" ]; then
    warn "$BIN/icebowd is a program of its own, so it was left alone. The host is at $HOST"
else
    ln -sfn "$HOST" "$BIN/icebowd"
fi
say "installed $("$HOST" --version) in $PLACE"

command -v git >/dev/null 2>&1 || warn "git is not installed, and the host needs it"
command -v bwrap >/dev/null 2>&1 || warn "plugins run only with bubblewrap: install the package 'bubblewrap'"

[ "$START" -eq 1 ] || exit 0

"$HOST" stop >/dev/null 2>&1 || true
"$HOST" start || die "the host did not start. Its log is ~/.icebow/host.log"
if [ -n "$NAME" ]; then
    "$HOST" name "$NAME" || warn "the name could not be set. Set it with: icebowd name \"$NAME\""
fi

case ":$PATH:" in
    *":$BIN:"*) COMMAND="icebowd" ;;
    *) COMMAND="$HOST" ;;
esac
printf '\n'
say "to reach this computer from your devices, pair it in Icebow there with this code:"
printf '\n'
"$HOST" invite || warn "no code could be made. Ask for one with: $COMMAND invite"
printf '\n'
say "for a new code: $COMMAND invite"
say "to add a folder as a project: $COMMAND add <folder>"
