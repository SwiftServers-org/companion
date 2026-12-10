#!/usr/bin/env bash
# Cross-compiles the macOS binary in Docker.
#
#   MACOS_SDK=/path/to/MacOSX.sdk scripts/build-macos.sh [aarch64-apple-darwin|x86_64-apple-darwin]
#
# CARGO_COMMAND and CARGO_ARGS run something other than a release build (scripts/check.sh).
#
# The SDK comes from Xcode on a Mac (Xcode.app/Contents/Developer/Platforms/MacOSX.platform/
# Developer/SDKs/MacOSX.sdk); copy it over, it isn't something we can ship.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
target="${1:-aarch64-apple-darwin}"
: "${MACOS_SDK:?set MACOS_SDK to a MacOSX.sdk folder}"

docker image inspect companion-macos >/dev/null 2>&1 \
  || docker build -t companion-macos -f "$root/docker/macos.Dockerfile" "$root/docker"

mkdir -p "$root/target-macos" "${CARGO_HOME:-$HOME/.cargo}/registry"
docker run --rm \
  -v "$root":/work -v "$root/target-macos":/work/target \
  -v "${CARGO_HOME:-$HOME/.cargo}/registry":/usr/local/cargo/registry \
  -v "$(realpath "$MACOS_SDK")":/sdk:ro \
  -e SDKROOT=/sdk -e MACOSX_DEPLOYMENT_TARGET=12.0 \
  -e CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=clang -e CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER=clang \
  -e CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS="-C link-arg=--target=arm64-apple-macos12 -C link-arg=-fuse-ld=lld -C link-arg=-isysroot/sdk" \
  -e CARGO_TARGET_X86_64_APPLE_DARWIN_RUSTFLAGS="-C link-arg=--target=x86_64-apple-macos12 -C link-arg=-fuse-ld=lld -C link-arg=-isysroot/sdk" \
  -e CC_aarch64_apple_darwin=clang -e CC_x86_64_apple_darwin=clang \
  -e CFLAGS_aarch64_apple_darwin="--target=arm64-apple-macos12 -isysroot /sdk" \
  -e CFLAGS_x86_64_apple_darwin="--target=x86_64-apple-macos12 -isysroot /sdk" \
  -w /work companion-macos sh -ec "
    cargo fetch --target $target
    # The vendored gpui_platform_apple build script needs gpui's sources (see vendor/README.md).
    export GPUI_CRATE_DIR=\$(ls -d /usr/local/cargo/registry/src/*/gpui-0.3.0 | head -1)
    cargo ${CARGO_COMMAND:-build} --release --target $target ${CARGO_ARGS:-}"
