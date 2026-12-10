# Builds the Linux release (AppImage, .deb, .rpm, .tar.gz). Ubuntu 22.04 so the binary runs on
# any distribution with glibc 2.35 or newer. Xvfb and Mesa are only there for the start-up check.
FROM ubuntu:22.04
ENV DEBIAN_FRONTEND=noninteractive PATH=/root/.cargo/bin:$PATH
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl build-essential clang pkg-config file \
    libssl-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libx11-xcb-dev libx11-dev libwayland-dev \
    libvulkan-dev libvulkan1 libfontconfig1-dev libfreetype6-dev libzstd-dev libasound2-dev \
    librsvg2-bin desktop-file-utils xvfb x11-apps imagemagick mesa-vulkan-drivers libgl1-mesa-dri libegl1 \
 && rm -rf /var/lib/apt/lists/* \
 && curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --component clippy,rustfmt \
 && cargo install cargo-deb cargo-generate-rpm --locked \
 && curl -sSfL -o /usr/local/bin/linuxdeploy \
    https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage \
 && chmod +x /usr/local/bin/linuxdeploy
# No FUSE inside containers: let AppImages unpack themselves instead of mounting.
ENV APPIMAGE_EXTRACT_AND_RUN=1
