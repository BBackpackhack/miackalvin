# syntax=docker/dockerfile:1.7
# ── build ────────────────────────────────────────────────────────────────
FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends libopus-dev pkg-config && rm -rf /var/lib/apt/lists/*
RUN rustup target add wasm32-unknown-unknown && cargo install --locked trunk
WORKDIR /src
COPY . .
RUN cargo build --release -p miackalvin-server --bins
RUN cd apps/ui && trunk build --release

# ── runtime ──────────────────────────────────────────────────────────────
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libopus0 tini && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home /data miackalvin && mkdir -p /data && chown miackalvin /data
COPY --from=build /src/target/release/miackalvin-server /usr/local/bin/
COPY --from=build /src/target/release/miackalvin-admin /usr/local/bin/
COPY --from=build /src/apps/ui/dist /srv/web
COPY deploy/config.example.toml /etc/miackalvin/config.toml
USER miackalvin
WORKDIR /data
ENV MIACKALVIN_CONFIG=/etc/miackalvin/config.toml \
    MIACKALVIN_SERVER__WEB_ROOT=/srv/web \
    MIACKALVIN_STORAGE__PATH=/data/media \
    MIACKALVIN_SEARCH__INDEX_PATH=/data/search
EXPOSE 8080/tcp 3478/udp
HEALTHCHECK --interval=30s --timeout=3s CMD ["/bin/sh", "-c", "exec 3<>/dev/tcp/127.0.0.1/8080"]
ENTRYPOINT ["/usr/bin/tini", "--", "miackalvin-server"]
