# syntax=docker/dockerfile:1.7

# The cargo builds below keep the crate downloads and their target/ folders in BuildKit cache
# mounts, so a source change reuses the compiled dependencies. `docker builder prune` empties
# them. Cargo only compares file times, and COPY keeps the times of the build context: a checkout
# older than the cached build would look unchanged. So each build first touches the sources, and
# the workspace's own crates are always compiled again.
# What is built is copied to /out, because a cache mount is not part of the image.
# The target/ caches are per Debian release as well: ffmpeg-sys-next doesn't notice when the
# FFmpeg headers change, so a newer release would keep the bindings made from the old ones.
# Docker's default cleanup drops cache mounts that weren't used for about two days, once they
# outgrow a small size limit, and the next build then compiles everything again.

ARG DEBIAN_RELEASE=trixie

# ---------------------------------------------------------------------------
# Stage 1: Build the pure-Rust WebAssembly frontend (crates/jf-web)
# Runs natively on BUILDPLATFORM since WASM output is architecture-independent.
# ---------------------------------------------------------------------------
FROM --platform=$BUILDPLATFORM rust:1-${DEBIAN_RELEASE} AS web-builder

ARG BUILDARCH
ARG DEBIAN_RELEASE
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
# The web client is built on the build machine whatever the image is for, so its caches are
# keyed by BUILDARCH.
RUN --mount=type=cache,id=jf-web-cargo-registry-${BUILDARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=jf-web-cargo-git-${BUILDARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=jf-web-target-${DEBIAN_RELEASE}-${BUILDARCH},target=/app/crates/jf-web/target,sharing=locked \
    --mount=type=cache,id=jf-web-trunk-${BUILDARCH},target=/root/.cache/trunk,sharing=locked \
    find . -path ./target -prune -o -type f -exec touch {} + \
    && trunk build --release
# Stamped after the build, so that a new commit doesn't rebuild the WASM.
ARG JF_BUILD_COMMIT=unknown
ARG JF_BUILD_DIRTY=false
RUN sh stamp-build-info.sh dist/index.html

# ---------------------------------------------------------------------------
# Stage 2: The Rust workspace and FFmpeg 7 headers, shared by the server and plugin builds
# ---------------------------------------------------------------------------
FROM rust:1-${DEBIAN_RELEASE} AS rust-builder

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

ARG TARGETARCH
ARG TARGETVARIANT
ARG DEBIAN_RELEASE
ARG JF_BUILD_COMMIT=unknown
ARG JF_BUILD_DIRTY=false
# The server and the plugin build share their caches: same Cargo.lock, mostly the same
# dependencies. Each target architecture has its own. Their ids differ from the web client's,
# so that the two builds of one image don't wait for each other.
RUN --mount=type=cache,id=jf-cargo-registry-${TARGETARCH}${TARGETVARIANT},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=jf-cargo-git-${TARGETARCH}${TARGETVARIANT},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=jf-target-${DEBIAN_RELEASE}-${TARGETARCH}${TARGETVARIANT},target=/app/target,sharing=locked \
    find Cargo.toml Cargo.lock migrations crates plugins -type f -exec touch {} + \
    && cargo build --release --bin jf-server \
    && mkdir /out && cp target/release/jf-server /out/

# ---------------------------------------------------------------------------
# Optional: the TheTVDB plugin as a folder to copy into appData/plugins. The image ships no
# plugins and a plain build skips these stages; export the folder with
#   docker build --target plugin-tvdb --output type=local,dest=<dir> .
# which writes <dir>/tvdb (build-release.sh --plugin tvdb does this).
# ---------------------------------------------------------------------------
FROM rust-builder AS plugin-tvdb-builder

ARG TARGETARCH
ARG TARGETVARIANT
ARG DEBIAN_RELEASE
RUN --mount=type=cache,id=jf-cargo-registry-${TARGETARCH}${TARGETVARIANT},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=jf-cargo-git-${TARGETARCH}${TARGETVARIANT},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=jf-target-${DEBIAN_RELEASE}-${TARGETARCH}${TARGETVARIANT},target=/app/target,sharing=locked \
    find Cargo.toml Cargo.lock migrations crates plugins -type f -exec touch {} + \
    && cargo build --release -p jellyfin-rust-plugin-tvdb \
    && mkdir /out && cp target/release/jellyfin-rust-plugin-tvdb /out/

FROM scratch AS plugin-tvdb

COPY --from=plugin-tvdb-builder /out/jellyfin-rust-plugin-tvdb /tvdb/
COPY plugins/tvdb/plugin.json plugins/tvdb/LICENSE /tvdb/

# ---------------------------------------------------------------------------
# Stage 4: Minimal Debian Trixie runtime with native libav* shared libraries
# ---------------------------------------------------------------------------
FROM debian:${DEBIAN_RELEASE}-slim AS runtime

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

COPY --from=server-builder /out/jf-server /usr/local/bin/jf-server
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
