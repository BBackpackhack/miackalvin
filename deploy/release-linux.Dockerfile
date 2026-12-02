# Build environment for the Linux desktop bundles (scripts/release-local.sh).
# Ubuntu 22.04 = the oldest glibc we support, so the .deb/.rpm/AppImage run on
# older distros too (a build on a rolling distro would need its newer glibc).
FROM ubuntu:22.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential curl ca-certificates git pkg-config file jq xdg-utils \
      libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev \
      libasound2-dev libopus-dev libssl-dev patchelf rpm cmake clang \
    && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable \
      -t wasm32-unknown-unknown
ARG TRUNK_VERSION=0.21.14
ARG TAURI_CLI_VERSION=2.13.0
RUN cargo install trunk --version $TRUNK_VERSION --locked \
 && cargo install tauri-cli --version $TAURI_CLI_VERSION --locked \
 && chmod -R a+rwX /opt/cargo /opt/rustup
