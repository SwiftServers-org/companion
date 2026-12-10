#!/usr/bin/env bash
# Cross-compiles dist/SwiftServers-Companion.exe in Docker with cargo-xwin, which downloads
# Microsoft's CRT and SDK libraries on first use (you accept their license by running it).
# CARGO_COMMAND and CARGO_ARGS run something other than a release build (scripts/check.sh).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"

docker image inspect companion-windows >/dev/null 2>&1 \
  || docker build -t companion-windows -f "$root/docker/windows.Dockerfile" "$root/docker"

cache="${XWIN_CACHE:-$HOME/.cache/companion-xwin}"
mkdir -p "$root/target-windows" "$root/dist" "$cache" "${CARGO_HOME:-$HOME/.cargo}/registry"
docker run --rm \
  -v "$root":/work -v "$root/target-windows":/work/target -v "$cache":/xwin \
  -v "${CARGO_HOME:-$HOME/.cargo}/registry":/usr/local/cargo/registry \
  -e XWIN_ACCEPT_LICENSE=1 -e XWIN_CACHE_DIR=/xwin \
  -e GPUI_SHADERS_DIR=/work/package/windows-shaders \
  -w /work companion-windows cargo xwin ${CARGO_COMMAND:-build} --release --target x86_64-pc-windows-msvc ${CARGO_ARGS:-}

[ "${CARGO_COMMAND:-build}" = build ] || exit 0
cp "$root/target-windows/x86_64-pc-windows-msvc/release/swift-companion.exe" "$root/dist/SwiftServers-Companion.exe"
echo "dist/SwiftServers-Companion.exe"
