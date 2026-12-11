#!/bin/sh
# Installs Spots, the self-hosted task tracker for you and your coding agents.
#
#   curl -fsSL https://reddragonlr.github.io/spots/install.sh | sh
#
# It downloads the release build for this machine, checks it against the release's SHA256SUMS,
# and puts `spots` in /usr/local/bin, using sudo only if it has to. Settings:
#   SPOTS_VERSION=v0.2.0          that release instead of the latest
#   SPOTS_INSTALL_DIR=~/.local/bin  there instead of /usr/local/bin
set -eu

say() { printf '%s\n' "$*"; }
fail() {
    printf 'spots install: %s\n' "$*" >&2
    exit 1
}

fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$2" "$1"
    else
        fail "needs curl or wget"
    fi
}

sha256_check() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum -c "$1" >/dev/null 2>&1
    else
        shasum -a 256 -c "$1" >/dev/null 2>&1
    fi
}

main() {
    releases=${SPOTS_RELEASES:-https://github.com/ReddragonLR/spots/releases}
    dir=${SPOTS_INSTALL_DIR:-/usr/local/bin}

    os=$(uname -s)
    arch=$(uname -m)
    # A shell running under Rosetta on an Apple silicon Mac still wants the arm64 build.
    if [ "$os" = Darwin ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
        arch=arm64
    fi
    case "$os $arch" in
        "Darwin arm64") target=aarch64-apple-darwin ;;
        "Darwin x86_64") target=x86_64-apple-darwin ;;
        "Linux x86_64" | "Linux amd64") target=x86_64-unknown-linux-musl ;;
        "Linux aarch64" | "Linux arm64") target=aarch64-unknown-linux-musl ;;
        MINGW* | MSYS* | CYGWIN*) fail "Spots runs on macOS and Linux. On Windows, run this in WSL." ;;
        *) fail "Spots has builds for macOS and Linux on arm64 and x86_64, not $os $arch. To build it yourself, see https://github.com/ReddragonLR/spots#install" ;;
    esac

    case ${SPOTS_VERSION:-latest} in
        latest) url=$releases/latest/download ;;
        v*) url=$releases/download/$SPOTS_VERSION ;;
        *) url=$releases/download/v$SPOTS_VERSION ;;
    esac

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    file=spots-$target.tar.gz
    say "Downloading Spots for $target"
    fetch "$url/$file" "$tmp/$file" || fail "couldn't download $url/$file"
    fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS" || fail "couldn't download $url/SHA256SUMS"
    grep " $file\$" "$tmp/SHA256SUMS" >"$tmp/sum" || fail "SHA256SUMS doesn't list $file"
    (cd "$tmp" && sha256_check sum) || fail "$file doesn't match its checksum, so nothing was installed"
    tar -xzf "$tmp/$file" -C "$tmp" spots

    sudo=
    mkdir -p "$dir" 2>/dev/null || true
    if ! [ -w "$dir" ]; then
        command -v sudo >/dev/null 2>&1 ||
            fail "can't write to $dir; set SPOTS_INSTALL_DIR to a directory you own, such as ~/.local/bin"
        sudo=sudo
        say "Installing to $dir needs sudo"
    fi
    $sudo mkdir -p "$dir"
    $sudo install -m 755 "$tmp/spots" "$dir/spots"

    say "Installed $("$dir/spots" --version) at $dir/spots"
    case ":$PATH:" in
        *":$dir:"*) ;;
        *) say "$dir isn't on your PATH yet; add it there, or run $dir/spots" ;;
    esac
    say ""
    say "Next, run Spots in the background and open the board:"
    say "  spots service install"
    say "  spots open"
}

# Nothing runs until the whole script has arrived.
main "$@"
