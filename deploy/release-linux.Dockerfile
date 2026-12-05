# Build environment for the Linux AppImage (scripts/release-local.sh).
# Ubuntu 22.04: the oldest glibc we support, and the WebKitGTK the AppImage
# bundles is the one CI used (a rolling distro's newer one behaves differently).
FROM ubuntu:22.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential curl ca-certificates git pkg-config file jq xdg-utils \
      libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev \
      libasound2-dev libopus-dev libssl-dev patchelf cmake clang \
      gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav \
      gstreamer1.0-nice \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable \
      -t wasm32-unknown-unknown
ARG TRUNK_VERSION=0.21.14
ARG TAURI_CLI_VERSION=2.13.0
RUN cargo install trunk --version $TRUNK_VERSION --locked \
 && cargo install tauri-cli --version $TAURI_CLI_VERSION --locked \
 && rm -rf /opt/cargo/registry \
 && chmod -R a+rwX /opt/cargo /opt/rustup
# GStreamer plugins: bundled into the AppImage (bundleMediaFramework) so
# <audio>/<video> work; without them WebKit aborts the page process.
# gstreamer1.0-nice: webrtcbin (GStreamer 1.20) builds its ICE transport from
# the nicesrc/nicesink elements; without them RTCPeerConnection exists but ICE
# never completes, so calls sit at "Connecting…".
# linuxdeploy is itself an AppImage; run it without FUSE inside the container.
ENV APPIMAGE_EXTRACT_AND_RUN=1
