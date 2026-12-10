#!/usr/bin/env bash
# Puts both macOS builds into one universal "SwiftServers Companion.app", signs it ad hoc and
# wraps it in dist/SwiftServers-Companion.dmg (and a .zip). Run build-macos.sh for both
# targets first.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/dist"
stage="$out/stage"
app="$stage/SwiftServers Companion.app"

docker image inspect companion-dmg >/dev/null 2>&1 \
  || docker build -t companion-dmg -f "$root/docker/dmg.Dockerfile" "$root/docker"

rm -rf "$stage" "$out/SwiftServers-Companion.dmg" "$out/SwiftServers-Companion.zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
sed "s/@VERSION@/$version/g" "$root/package/Info.plist" > "$app/Contents/Info.plist"
printf 'APPL????' > "$app/Contents/PkgInfo"

docker run --rm -v "$root":/work -w /work companion-macos sh -ec '
  lipo -create target-macos/aarch64-apple-darwin/release/swift-companion \
    target-macos/x86_64-apple-darwin/release/swift-companion \
    -output "dist/stage/SwiftServers Companion.app/Contents/MacOS/swift-companion"'

docker run --rm -v "$root":/work -w /work companion-dmg sh -ec '
  icons=$(mktemp -d)
  for size in 16 32 48 128 256 512 1024; do
    rsvg-convert -w $size -h $size package/icon.svg -o $icons/$size.png
  done
  png2icns "dist/stage/SwiftServers Companion.app/Contents/Resources/AppIcon.icns" $icons/*.png >/dev/null'

docker run --rm -v "$root":/work -w /work companion-macos rcodesign sign "dist/stage/SwiftServers Companion.app"

# An ISO renamed to .dmg doesn't mount on current macOS, so this builds a real HFS+ image.
docker run --rm -v "$root":/work -w /work/dist companion-dmg bash -ec '
  size=$(( $(du -sm stage | cut -f1) + 24 ))
  dd if=/dev/zero of=app.img bs=1M count=$size status=none
  mkfs.hfsplus -v "SwiftServers Companion" app.img >/dev/null
  hfsplus app.img addall stage >/dev/null
  hfsplus app.img chmod 755 "/SwiftServers Companion.app/Contents/MacOS/swift-companion"
  hfsplus app.img symlink /Applications /Applications
  dmg dmg app.img SwiftServers-Companion.dmg >/dev/null
  rm app.img
  (cd stage && zip -qry ../SwiftServers-Companion.zip "SwiftServers Companion.app")'

echo "dist/SwiftServers-Companion.dmg"
