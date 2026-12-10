#!/usr/bin/env bash
# Formatting and clippy for macOS (with and without the demo feature), Windows and Linux. Run before
# committing; it should print no warnings.
#
#   MACOS_SDK=/path/to/MacOSX.sdk scripts/check.sh
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"

docker image inspect companion-macos >/dev/null 2>&1 \
  || docker build -t companion-macos -f "$root/docker/macos.Dockerfile" "$root/docker"
docker run --rm -v "$root":/work -w /work companion-macos cargo fmt --check

export CARGO_COMMAND=clippy
CARGO_ARGS="-- -D warnings" "$root/scripts/build-macos.sh" aarch64-apple-darwin
CARGO_ARGS="--features demo -- -D warnings" "$root/scripts/build-macos.sh" aarch64-apple-darwin
CARGO_ARGS="-- -D warnings" "$root/scripts/build-windows.sh"
CARGO_ARGS="-- -D warnings" "$root/scripts/build-linux.sh"
echo "check: all good"
