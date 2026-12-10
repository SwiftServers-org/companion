# Cross-compiles the app for macOS (both architectures) and signs the bundle.
FROM rust:1-slim-bookworm
RUN apt-get update \
 && apt-get install -y --no-install-recommends clang-16 lld-16 llvm-16 pkg-config libssl-dev \
 && rm -rf /var/lib/apt/lists/* \
 && ln -s /usr/bin/clang-16 /usr/local/bin/clang \
 && ln -s /usr/bin/ld64.lld-16 /usr/local/bin/ld64.lld \
 && ln -s /usr/bin/llvm-lipo-16 /usr/local/bin/lipo \
 && rustup target add aarch64-apple-darwin x86_64-apple-darwin \
 && rustup component add rustfmt clippy \
 && cargo install apple-codesign --locked --bin rcodesign
