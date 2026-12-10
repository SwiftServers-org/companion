#!/usr/bin/env bash
# Builds every platform and publishes a GitHub release for the version in Cargo.toml.
#
#   MACOS_SDK=/path/to/MacOSX.sdk scripts/release.sh
#
# Before running: bump `version` in Cargo.toml, add a matching `## <version>` section to
# CHANGELOG.md, commit both and push to main. The script refuses anything else, tags the
# commit as v<version>, and uploads the macOS, Windows and Linux builds. Releases are made here on
# purpose, not in GitHub Actions.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
tag="v$version"
: "${MACOS_SDK:?set MACOS_SDK to a MacOSX.sdk folder}"

fail() { echo "release: $*" >&2; exit 1; }
[ "$(git branch --show-current)" = main ] || fail "not on main"
[ -z "$(git status --porcelain)" ] || fail "uncommitted changes"
git ls-files | grep -qE '^(target[^/]*|dist)/' && fail "build output is committed; remove it and add the folder to .gitignore"
git fetch -q --tags origin main
[ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || fail "main isn't the same as origin/main; push or pull first"
git rev-parse -q --verify "refs/tags/$tag" >/dev/null && fail "$tag already exists; bump the version in Cargo.toml"
gh release view "$tag" >/dev/null 2>&1 && fail "a release called $tag already exists"

notes=$(awk -v v="## $version" '$0 == v { found = 1; next } /^## / && found { exit } found' CHANGELOG.md)
[ -n "$(echo "$notes" | tr -d '[:space:]')" ] || fail "CHANGELOG.md has no '## $version' section"

echo "Building $tag"
scripts/build-macos.sh aarch64-apple-darwin
scripts/build-macos.sh x86_64-apple-darwin
scripts/package-macos.sh
scripts/build-windows.sh
scripts/build-linux.sh

files=(
  dist/SwiftServers-Companion.dmg
  dist/SwiftServers-Companion.zip
  dist/SwiftServers-Companion.exe
  dist/SwiftServers-Companion-x86_64.AppImage
  "dist/swift-companion_${version}_amd64.deb"
  "dist/swift-companion-${version}.x86_64.rpm"
  "dist/swift-companion-${version}-linux-x86_64.tar.gz"
)
for file in "${files[@]}"; do [ -s "$file" ] || fail "$file is missing"; done

git tag -a "$tag" -m "$version"
git push -q origin "$tag"
gh release create "$tag" "${files[@]}" --title "$version" --notes "$notes" --latest
echo "Released $tag: $(gh release view "$tag" --json url --jq .url)"
