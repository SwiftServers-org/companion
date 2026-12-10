# Cross-compiles the app for Windows with cargo-xwin. Wine is only needed to rebuild the
# D3D11 shaders (see tools/d3dcompile).
FROM rust:1-slim-bookworm
RUN dpkg --add-architecture i386 \
 && apt-get update \
 && apt-get install -y --no-install-recommends clang-16 lld-16 llvm-16 wine wine64 ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && ln -s /usr/bin/clang-16 /usr/local/bin/clang-cl \
 && ln -s /usr/bin/lld-link-16 /usr/local/bin/lld-link \
 && ln -s /usr/bin/llvm-lib-16 /usr/local/bin/llvm-lib \
 && ln -s /usr/bin/llvm-ar-16 /usr/local/bin/llvm-ar \
 && ln -s /usr/bin/llvm-rc-16 /usr/local/bin/llvm-rc \
 && rustup target add x86_64-pc-windows-msvc \
 && cargo install cargo-xwin --locked
RUN rustup component add clippy rustfmt
