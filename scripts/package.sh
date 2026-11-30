#!/usr/bin/env bash
# Packages a built target/bundle/abyss.app into distributable macOS release
# artifacts (.dmg, .zip, and SHA256SUMS.txt).
#
#   scripts/bundle.sh
#   scripts/package.sh
#
# Output goes to target/release-artifacts/ (or $ABYSS_DIST_DIR).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "package.sh: macOS only" >&2
    exit 1
fi

target_dir="$(cargo metadata --format-version 1 --no-deps | plutil -extract target_directory raw -o - -)"
version="$(cargo pkgid -p abyss)"
version="${version##*[#@]}"
if [[ -z "$target_dir" || -z "$version" ]]; then
    echo "package.sh: could not read target directory or version from cargo metadata" >&2
    exit 1
fi

bundle="$target_dir/bundle/abyss.app"
if [[ ! -d "$bundle" ]]; then
    echo "package.sh: missing $bundle (run scripts/bundle.sh first)" >&2
    exit 1
fi

codesign --verify --deep --strict "$bundle"

arch="$(uname -m)"
case "$arch" in
    arm64|x86_64) ;;
    *) echo "package.sh: unsupported macOS architecture: $arch" >&2; exit 1 ;;
esac

dist="${ABYSS_DIST_DIR:-$target_dir/release-artifacts}"
rm -rf "$dist"
mkdir -p "$dist"

stem="abyss-${version}-macos-${arch}"
zip_path="$dist/${stem}.zip"
dmg_path="$dist/${stem}.dmg"

# Use ditto so macOS code signatures, symlinks and extended attributes survive.
ditto -c -k --sequesterRsrc --keepParent "$bundle" "$zip_path"

# Build a clean read-only DMG containing abyss.app and an /Applications symlink.
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
ditto "$bundle" "$stage/abyss.app"
ln -s /Applications "$stage/Applications"

hdiutil create \
    -volname "abyss ${version}" \
    -srcfolder "$stage" \
    -ov \
    -format UDZO \
    "$dmg_path" >/dev/null

(
    cd "$dist"
    shasum -a 256 "${stem}.dmg" "${stem}.zip" >SHA256SUMS.txt
)

echo "packaged:"
ls -lh "$dist"
cat "$dist/SHA256SUMS.txt"
