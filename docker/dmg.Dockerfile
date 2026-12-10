# Makes the .icns icon and the .dmg (HFS+ inside UDIF) without a Mac.
FROM ubuntu:24.04
RUN apt-get update \
 && apt-get install -y --no-install-recommends git ca-certificates build-essential cmake zlib1g-dev libssl-dev \
    libbz2-dev liblzma-dev hfsprogs zip librsvg2-bin icnsutils imagemagick \
 && rm -rf /var/lib/apt/lists/* \
 && git clone --depth 1 https://github.com/mozilla/libdmg-hfsplus /src \
 && cmake -S /src -B /src/build && cmake --build /src/build -j \
 && cp /src/build/dmg/dmg /src/build/hfs/hfsplus /usr/local/bin/ && rm -rf /src
