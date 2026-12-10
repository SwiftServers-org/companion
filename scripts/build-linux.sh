#!/usr/bin/env bash
# Builds the Linux release in Docker: an AppImage (any distribution, updates itself), a .deb, an
# .rpm and a plain .tar.gz, all in dist/. Then starts the AppImage under Xvfb to make sure it
# opens a window, and saves a screenshot as dist/linux-check.png.
#
# CARGO_COMMAND and CARGO_ARGS run something other than a release build (scripts/check.sh).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"

docker image inspect companion-linux >/dev/null 2>&1 \
  || docker build -t companion-linux -f "$root/docker/linux.Dockerfile" "$root/docker"

mkdir -p "$root/target-linux" "$root/dist" "${CARGO_HOME:-$HOME/.cargo}/registry"
run() {
  docker run --rm -v "$root":/work -v "$root/target-linux":/work/target \
    -v "${CARGO_HOME:-$HOME/.cargo}/registry":/root/.cargo/registry -w /work companion-linux sh -ec "$1"
}

if [ "${CARGO_COMMAND:-build}" != build ]; then
  run "cargo ${CARGO_COMMAND} --release ${CARGO_ARGS:-}"
  exit 0
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
run "
  cargo build --release
  mkdir -p target/linux-icons
  for size in 256 512; do rsvg-convert -w \$size -h \$size package/icon.svg -o target/linux-icons/\$size.png; done

  # AppImage
  rm -rf target/AppDir
  linuxdeploy --appdir target/AppDir \
    --executable target/release/swift-companion \
    --desktop-file package/linux/swift-companion.desktop \
    --icon-file target/linux-icons/256.png --icon-filename swift-companion \
    --output appimage >/dev/null
  mv SwiftServers_Companion-*.AppImage dist/SwiftServers-Companion-x86_64.AppImage

  # .deb and .rpm (their metadata is in Cargo.toml)
  cargo deb --no-build --no-strip --output dist/swift-companion_${version}_amd64.deb >/dev/null
  cargo generate-rpm --output dist/swift-companion-${version}.x86_64.rpm

  # .tar.gz with the binary, desktop file and icon
  rm -rf target/tarball && mkdir -p target/tarball/swift-companion
  cp target/release/swift-companion package/linux/swift-companion.desktop target/tarball/swift-companion/
  cp target/linux-icons/256.png target/tarball/swift-companion/swift-companion.png
  tar -C target/tarball -czf dist/swift-companion-${version}-linux-x86_64.tar.gz swift-companion
"

# Start-up check: the AppImage has to bring up a window and draw something.
run "
  Xvfb :9 -screen 0 1180x760x24 >/dev/null 2>&1 &
  sleep 1
  mkdir -p /tmp/xdg && chmod 700 /tmp/xdg
  # Software Vulkan (lavapipe) draws nothing on Xvfb; hiding it makes GPUI use OpenGL, which
  # does. Real GPUs aren't affected.
  VK_ICD_FILENAMES=/nonexistent.json XDG_RUNTIME_DIR=/tmp/xdg HOME=/tmp/check DISPLAY=:9 timeout 15 dist/SwiftServers-Companion-x86_64.AppImage >/tmp/run.log 2>&1 &
  sleep 10
  import -display :9 -window root dist/linux-check.png
  colours=\$(convert dist/linux-check.png -format %k info:)
  if [ \"\$colours\" -lt 10 ]; then
    echo 'linux check: the window looks empty' >&2
    cat /tmp/run.log >&2
    exit 1
  fi
  echo \"linux check: window drawn (\$colours colours)\"
"
ls -1 "$root/dist" | grep -iE 'appimage|\.deb|\.rpm|tar\.gz'
