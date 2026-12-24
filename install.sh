#!/bin/sh
# Install or update emuneko from GitHub Releases.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/seb-sep/emuneko/master/install.sh | sh
#
# Optional environment variables:
#   EMUNEKO_VERSION      Release tag to install (e.g. v0.1.0). Defaults to latest.
#   EMUNEKO_INSTALL_DIR  Directory for the binary. Defaults to $HOME/.local/bin.
#   EMUNEKO_REPO         GitHub owner/repo. Defaults to seb-sep/emuneko.

set -eu

REPO="${EMUNEKO_REPO:-seb-sep/emuneko}"
INSTALL_DIR="${EMUNEKO_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${EMUNEKO_VERSION:-latest}"

fail() {
    printf 'error: %s\n' "$1" >&2
    exit 1
}

need() {
    command -v "$1" >/dev/null 2>&1 || fail "missing required command: $1"
}

detect_target() {
    os="$(uname -s)"
    arch="$(uname -m)"
    case "${os}:${arch}" in
        Darwin:arm64)
            printf 'aarch64-apple-darwin'
            ;;
        Linux:x86_64 | Linux:amd64)
            printf 'x86_64-unknown-linux-gnu'
            ;;
        *)
            fail "no prebuilt release for ${os} ${arch} (build from source with cargo instead)"
            ;;
    esac
}

verify_sha256() {
    dir="$1"
    file="$2"
    if command -v shasum >/dev/null 2>&1; then
        (cd "$dir" && shasum -a 256 -c "$file" >/dev/null)
    elif command -v sha256sum >/dev/null 2>&1; then
        (cd "$dir" && sha256sum -c "$file" >/dev/null)
    else
        fail "need shasum or sha256sum to verify the download"
    fi
}

main() {
    need curl
    need tar

    target="$(detect_target)"
    archive="emuneko-${target}.tar.gz"
    checksum="${archive}.sha256"

    if [ "$VERSION" = "latest" ]; then
        base_url="https://github.com/${REPO}/releases/latest/download"
    else
        base_url="https://github.com/${REPO}/releases/download/${VERSION}"
    fi

    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT

    printf 'Downloading %s (%s)...\n' "$archive" "$VERSION"
    curl -fsSL "${base_url}/${archive}" -o "${tmp}/${archive}" \
        || fail "failed to download ${base_url}/${archive}"
    curl -fsSL "${base_url}/${checksum}" -o "${tmp}/${checksum}" \
        || fail "failed to download ${base_url}/${checksum}"

    verify_sha256 "$tmp" "$checksum" || fail "checksum verification failed"

    tar -xzf "${tmp}/${archive}" -C "$tmp"
    bin="${tmp}/emuneko-${target}/emuneko"
    [ -f "$bin" ] || fail "archive did not contain expected binary"

    mkdir -p "$INSTALL_DIR"
    staged="${INSTALL_DIR}/.emuneko.tmp.$$"
    cp "$bin" "$staged"
    chmod 0755 "$staged"
    mv -f "$staged" "${INSTALL_DIR}/emuneko"

    printf 'Installed %s to %s/emuneko\n' "$("${INSTALL_DIR}/emuneko" --version)" "$INSTALL_DIR"

    case ":${PATH}:" in
        *":${INSTALL_DIR}:"*) ;;
        *)
            printf '\nAdd %s to your PATH:\n  export PATH="%s:$PATH"\n' "$INSTALL_DIR" "$INSTALL_DIR"
            ;;
    esac
}

main "$@"
