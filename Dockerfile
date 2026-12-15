# syntax=docker/dockerfile:1
#
# Offtray server container image: one statically configured, non-root,
# shell-less process. See docs/self-hosting/container.md.
#
#   docker buildx build --platform linux/amd64,linux/arm64 -t offtray-server .
#   docker build -t offtray-server .            # the native architecture only
#
# Stages:
#   web      builds the web UI (architecture-independent, so it runs on the
#            build machine's platform even when cross-building)
#   server   compiles offtray-server for the target platform with the web UI
#            embedded, path-remapped and verified by scripts/build-release.sh
#   runtime  gcr.io/distroless/cc: glibc, libgcc, libcrypto (SQLCipher's page
#            cipher on Linux) and the Debian CA bundle (provider TLS roots).
#            No shell, no package manager, no curl; UID/GID 65532 (nonroot).
#
# Every base image is pinned by digest (multi-arch index); the tag is the
# comment beside it. Keep the Rust and Node versions in step with
# rust-toolchain.toml and .node-version (checked by
# crates/offtray-server/tests/deploy_hardening.rs).
#
# Secrets never enter this image: keys are mounted at run time (Compose
# secrets or read-only bind mounts) and are never build arguments, ENV values
# or COPY sources (.dockerignore excludes key and certificate files too).

ARG RUST_IMAGE=docker.io/library/rust:1.100.1-slim-trixie@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578
ARG NODE_IMAGE=docker.io/library/node:24.23.0-trixie-slim@sha256:83079001d4ca6bf276035aa1c7b819b9542fc87a858a4fdc52ccc014bbf92143
ARG RUNTIME_IMAGE=gcr.io/distroless/cc-debian13:nonroot@sha256:29ee70762214fe8190cea04ef1c0a84a8365879e047ce8f911ae5a5ab2355fa2

# ---------------------------------------------------------------- web UI
FROM --platform=$BUILDPLATFORM ${NODE_IMAGE} AS web
WORKDIR /src
ENV CI=true \
    COREPACK_ENABLE_DOWNLOAD_PROMPT=0
COPY . .
# pnpm is pinned by package.json "packageManager"; corepack fetches that
# exact version. Only the web app and its workspace dependencies install.
RUN --mount=type=cache,target=/root/.local/share/pnpm/store,sharing=locked \
    corepack enable \
 && pnpm install --frozen-lockfile --filter @offtray/web... \
 && pnpm --filter @offtray/web build \
 && test -f apps/web/dist/index.html

# ---------------------------------------------------------------- server
FROM ${RUST_IMAGE} AS server
ARG TARGETARCH
# libssl-dev: SQLCipher's page cipher links the system libcrypto on Linux
# (offtray-storage README, "SQLCipher build matrix"); the runtime image
# provides libcrypto.so.3. binutils: `strings` for the path check.
RUN apt-get update \
 && apt-get install -y --no-install-recommends libssl-dev pkg-config binutils \
 && rm -rf /var/lib/apt/lists/*
# RUSTUP_TOOLCHAIN: use the toolchain the image ships (the version in
# rust-toolchain.toml) without downloading the clippy/rustfmt components that
# file lists. The source and HOME paths differ from the names
# scripts/build-release.sh remaps them to, so its "no build paths" check is
# meaningful here too.
ENV RUSTUP_TOOLCHAIN=1.100.1 \
    CARGO_TERM_COLOR=never \
    HOME=/build/home
WORKDIR /build/src
COPY . .
COPY --from=web /src/apps/web/dist apps/web/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=offtray-target-${TARGETARCH},target=/build/target,sharing=locked \
    mkdir -p "$HOME" \
 && scripts/build-release.sh --skip-web --target-dir /build/target/release-dist \
 && install -D -m 0755 /build/target/release-dist/release/offtray-server /out/usr/local/bin/offtray-server \
 && /out/usr/local/bin/offtray-server version | grep -q 'web UI embedded'
# Directories the runtime needs, created here because the runtime image has
# no shell: the data volume's mount point and the key directory (0700; the
# key files are mounted into it read-only at run time).
# Copy these as children of a staging tree. Copying an empty directory to
# its own destination can leave the builder-created destination at 0755.
RUN install -d -m 0755 /out/mounts/run \
 && install -d -m 0700 -o 65532 -g 65532 /out/mounts/data /out/mounts/backups /out/mounts/run/offtray-keys

# ---------------------------------------------------------------- runtime
FROM ${RUNTIME_IMAGE} AS runtime
ARG VERSION=0.1.0
ARG REVISION=unknown
LABEL org.opencontainers.image.title="Offtray server" \
      org.opencontainers.image.description="Offtray: a private, self-hosted email client and sync server (headless offtray-server with the web UI built in)." \
      org.opencontainers.image.source="https://github.com/bradwasf/offtray" \
      org.opencontainers.image.url="https://github.com/bradwasf/offtray" \
      org.opencontainers.image.documentation="https://github.com/bradwasf/offtray/blob/main/docs/self-hosting/container.md" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.vendor="The Offtray contributors" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}"
COPY --from=server /out/usr/local/bin/offtray-server /usr/local/bin/offtray-server
COPY --from=server /out/mounts/ /
USER 65532:65532
VOLUME ["/data", "/backups"]
EXPOSE 8484
STOPSIGNAL SIGTERM
# Plain GET /healthz over loopback by the server binary itself (no curl in
# the image). Reads only the configuration, never the keys; prints no secret.
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD ["/usr/local/bin/offtray-server", "healthcheck", "--data-dir", "/data"]
ENTRYPOINT ["/usr/local/bin/offtray-server"]
CMD ["run", "--data-dir", "/data"]
