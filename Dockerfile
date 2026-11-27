# syntax=docker/dockerfile:1
# CrossRate monitoring service. One replica owns all device monitors and the
# SQLite file; scale up only after replacing the single-owner scheduler.

FROM rust:1.90-bookworm AS builder
WORKDIR /src

# Workspace manifests first, so dependency compilation is cached independently
# of source edits.
COPY Cargo.toml Cargo.lock ./
COPY crates/crossrate-core/Cargo.toml crates/crossrate-core/
COPY crates/crossrate-server/Cargo.toml crates/crossrate-server/
COPY crates/crossrate-server/migrations crates/crossrate-server/migrations
COPY src-tauri/Cargo.toml src-tauri/
COPY src-tauri/plugins/crossrate-mobile/Cargo.toml src-tauri/plugins/crossrate-mobile/

# Build only the service. Tauri and the mobile plugin native projects are not
# needed in this image.
COPY crates/crossrate-core/src crates/crossrate-core/src
COPY crates/crossrate-server/src crates/crossrate-server/src

# Cargo parses every workspace member manifest even when building a single
# package, so the non-service members still need their lib targets to exist on
# disk. Their sources are never compiled and do not reach the runtime image.
COPY src-tauri/src src-tauri/src
COPY src-tauri/build.rs src-tauri/
COPY src-tauri/plugins/crossrate-mobile/src src-tauri/plugins/crossrate-mobile/src
COPY src-tauri/plugins/crossrate-mobile/build.rs src-tauri/plugins/crossrate-mobile/

RUN cargo build --release -p crossrate-server --locked

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl sqlite3 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 crossrate \
    && useradd --system --uid 10001 --gid crossrate --home /data crossrate \
    && mkdir -p /data \
    && chown -R crossrate:crossrate /data

COPY --from=builder /src/target/release/crossrate-server /usr/local/bin/crossrate-server

USER crossrate
VOLUME ["/data"]
EXPOSE 8080

ENV CROSSRATE_BIND=0.0.0.0:8080 \
    CROSSRATE_DB_PATH=/data/crossrate.db \
    RUST_LOG=info

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/healthz >/dev/null || exit 1

ENTRYPOINT ["crossrate-server"]
CMD ["serve"]
