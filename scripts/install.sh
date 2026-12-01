#!/usr/bin/env bash
# Installs abyss.app on macOS.
#
# Prebuilt release (Apple Silicon):
#   curl -fsSL https://raw.githubusercontent.com/tac0turtle/abyss/main/scripts/install.sh | bash
#
# Specific version or custom directory:
#   curl -fsSL https://raw.githubusercontent.com/tac0turtle/abyss/main/scripts/install.sh | bash -s -- --version v0.1.1
#   scripts/install.sh --dir "$HOME/Applications"
#
# Build and install from a local checkout (Apple Silicon or Intel):
#   scripts/install.sh --from-source
set -euo pipefail

repo="${ABYSS_REPO:-tac0turtle/abyss}"
version="${ABYSS_VERSION:-}"
install_dir=""
from_source=0

usage() {
    cat <<'EOF'
usage: install.sh [--version vX.Y.Z] [--dir DIR] [--from-source]

Options:
  --version TAG   Install a specific GitHub Release tag (default: latest)
  --dir DIR       Install directory (default: /Applications, or ~/Applications)
  --from-source   Build from the local git checkout via scripts/bundle.sh
EOF
}

while [[ "$#" -gt 0 ]]; do
    case "$1" in
        --version)
            [[ "$#" -ge 2 ]] || { echo "install.sh: --version requires a value" >&2; exit 2; }
            version="$2"
            shift 2
            ;;
        --dir)
            [[ "$#" -ge 2 ]] || { echo "install.sh: --dir requires a value" >&2; exit 2; }
            install_dir="$2"
            shift 2
            ;;
        --from-source)
            from_source=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "install.sh: unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "install.sh: abyss currently supports macOS only." >&2
    exit 1
fi

if [[ -z "$install_dir" ]]; then
    if [[ -w /Applications ]]; then
        install_dir="/Applications"
    else
        install_dir="$HOME/Applications"
        mkdir -p "$install_dir"
    fi
fi

install_bundle() {
    local src="$1"
    local dst="$install_dir/abyss.app"
    codesign --verify --deep --strict "$src"
    rm -rf "$dst"
    ditto "$src" "$dst"
    echo "Installed $dst"
    echo "Open it with: open \"$dst\""
    echo "To connect to Telegram, see: https://github.com/${repo}/blob/main/docs/connecting.md"
}

if [[ "$from_source" -eq 1 ]]; then
    root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
    "$root/scripts/bundle.sh"
    target_dir="$(cd "$root" && cargo metadata --format-version 1 --no-deps | plutil -extract target_directory raw -o - -)"
    install_bundle "$target_dir/bundle/abyss.app"
    exit 0
fi

arch="$(uname -m)"
if [[ "$arch" != "arm64" ]]; then
    echo "install.sh: prebuilt releases currently target Apple Silicon (arm64); detected $arch." >&2
    echo "Clone https://github.com/${repo} and run: scripts/install.sh --from-source" >&2
    exit 1
fi

if [[ -z "$version" ]]; then
    if release_json="$(curl -fsSL -H "Accept: application/vnd.github+json" \
        "https://api.github.com/repos/${repo}/releases/latest" 2>/dev/null)"; then
        version="$(plutil -extract tag_name raw -o - - <<<"$release_json" 2>/dev/null || true)"
    fi
    if [[ -z "$version" ]]; then
        releases_json="$(curl -fsSL -H "Accept: application/vnd.github+json" \
            "https://api.github.com/repos/${repo}/releases?per_page=1")"
        version="$(plutil -extract 0.tag_name raw -o - - <<<"$releases_json" 2>/dev/null || true)"
    fi
    if [[ -z "$version" ]]; then
        echo "install.sh: could not determine latest release tag from GitHub." >&2
        exit 1
    fi
fi

ver="${version#v}"
archive="abyss-${ver}-macos-${arch}.zip"
base_url="https://github.com/${repo}/releases/download/${version}"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading abyss ${version} (${arch})..."
curl -fsSL -o "$tmp/$archive" "${base_url}/${archive}"
curl -fsSL -o "$tmp/SHA256SUMS.txt" "${base_url}/SHA256SUMS.txt"

expected="$(awk -v file="$archive" '$2 == file { print $1; exit }' "$tmp/SHA256SUMS.txt")"
if [[ -z "$expected" ]]; then
    echo "install.sh: ${archive} not found in SHA256SUMS.txt" >&2
    exit 1
fi
actual="$(shasum -a 256 "$tmp/$archive" | awk '{ print $1 }')"
if [[ "$actual" != "$expected" ]]; then
    echo "install.sh: SHA-256 checksum mismatch for ${archive}" >&2
    echo "  expected: $expected" >&2
    echo "  actual:   $actual" >&2
    exit 1
fi
echo "Verified SHA-256 checksum."

ditto -x -k "$tmp/$archive" "$tmp/unpacked"
if [[ ! -d "$tmp/unpacked/abyss.app" ]]; then
    echo "install.sh: archive did not contain abyss.app" >&2
    exit 1
fi

install_bundle "$tmp/unpacked/abyss.app"
