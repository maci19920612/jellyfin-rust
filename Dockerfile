# syntax=docker/dockerfile:1.7

# ---------------------------------------------------------------------------
# Stage 1: Build the pure-Rust WebAssembly frontend (crates/jf-web)
# Runs natively on BUILDPLATFORM since WASM output is architecture-independent.
# ---------------------------------------------------------------------------
FROM --platform=$BUILDPLATFORM rust:1-trixie AS web-builder

ARG BUILDARCH
ARG TRUNK_VERSION=0.21.14

WORKDIR /app/crates/jf-web

RUN rustup target add wasm32-unknown-unknown \
    && case "${BUILDARCH}" in \
        arm64) TRUNK_TARGET="aarch64-unknown-linux-gnu" ;; \
        amd64) TRUNK_TARGET="x86_64-unknown-linux-gnu" ;; \
        *) echo "Unsupported BUILDARCH: ${BUILDARCH}" >&2; exit 1 ;; \
    esac \
    && curl -fsSL "https://github.com/trunk-rs/trunk/releases/download/v${TRUNK_VERSION}/trunk-${TRUNK_TARGET}.tar.gz" \
        | tar -xz -C /usr/local/bin trunk \
    && trunk --version

COPY crates/jf-web/ ./
ARG JF_BUILD_COMMIT=unknown
ARG JF_BUILD_DIRTY=false
ENV JF_BUILD_COMMIT=${JF_BUILD_COMMIT} \
    JF_BUILD_DIRTY=${JF_BUILD_DIRTY}
RUN trunk build --release

# ---------------------------------------------------------------------------
# Stage 2: The Rust workspace and FFmpeg 7 headers, shared by the server and plugin builds
# ---------------------------------------------------------------------------
FROM rust:1-trixie AS rust-builder

RUN apt-get update && apt-get install -y --no-install-recommends \
        pkg-config \
        clang \
        libclang-dev \
        libavformat-dev \
        libavcodec-dev \
        libavutil-dev \
        libswscale-dev \
        libswresample-dev \
        libavfilter-dev \
        libavdevice-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY migrations ./migrations
COPY crates ./crates
COPY plugins ./plugins

# ---------------------------------------------------------------------------
# Stage 3: Build the native jf-server binary linked against libav* (FFmpeg 7)
# ---------------------------------------------------------------------------
FROM rust-builder AS server-builder

ARG JF_BUILD_COMMIT=unknown
ARG JF_BUILD_DIRTY=false
ENV JF_BUILD_COMMIT=${JF_BUILD_COMMIT} \
    JF_BUILD_DIRTY=${JF_BUILD_DIRTY}
RUN cargo build --release --bin jf-server

# ---------------------------------------------------------------------------
# Optional: the TheTVDB plugin as a folder to copy into appData/plugins. The image ships no
# plugins and a plain build skips these stages; export the folder with
#   docker build --target plugin-tvdb --output type=local,dest=<dir> .
# which writes <dir>/tvdb (build-release.sh --plugin tvdb does this).
# ---------------------------------------------------------------------------
FROM rust-builder AS plugin-tvdb-builder

RUN cargo build --release -p jellyfin-rust-plugin-tvdb

FROM scratch AS plugin-tvdb

COPY --from=plugin-tvdb-builder /app/target/release/jellyfin-rust-plugin-tvdb /tvdb/
COPY plugins/tvdb/plugin.json plugins/tvdb/LICENSE /tvdb/

# ---------------------------------------------------------------------------
# Stage 4: Minimal Debian Trixie runtime with native libav* shared libraries
# ---------------------------------------------------------------------------
FROM debian:trixie-slim AS runtime

# VA-API drivers for JF_HWACCEL=vaapi (Mesa for AMD, the Intel media drivers on amd64) and the
# oneVPL GPU runtime for JF_HWACCEL=qsv (Intel, amd64). NVENC needs the NVIDIA Container
# Toolkit, which adds the driver's libraries when the container starts.
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        libavformat61 \
        libavcodec61 \
        libavutil59 \
        libswscale8 \
        libswresample5 \
        libavfilter10 \
        libavdevice61 \
        mesa-va-drivers \
    && if [ "$(dpkg --print-architecture)" = "amd64" ]; then \
        apt-get install -y --no-install-recommends \
            intel-media-va-driver \
            i965-va-driver \
            libmfx-gen1.2; \
    fi \
    && rm -rf /var/lib/apt/lists/*

RUN groupadd --gid 1000 jellyfin \
    && useradd --uid 1000 --gid 1000 --home-dir /config --shell /usr/sbin/nologin jellyfin \
    && mkdir -p /config /media /usr/share/jellyfin-web \
    && chown -R jellyfin:jellyfin /config /usr/share/jellyfin-web

COPY --from=server-builder /app/target/release/jf-server /usr/local/bin/jf-server
COPY --from=web-builder /app/crates/jf-web/dist /usr/share/jellyfin-web

ENV JF_HOST=0.0.0.0 \
    JF_PORT=8096 \
    JF_DATA_DIR=/config \
    JF_MEDIA_DIR=/media \
    JF_WEB_DIR=/usr/share/jellyfin-web \
    JF_HWACCEL=none \
    MALLOC_ARENA_MAX=2 \
    RUST_LOG=info,tower_http=info,sqlx=warn

EXPOSE 8096/tcp
EXPOSE 1900/udp

VOLUME ["/config", "/media"]

USER jellyfin

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -sf http://127.0.0.1:8096/health || exit 1

ENTRYPOINT ["/usr/local/bin/jf-server"]
