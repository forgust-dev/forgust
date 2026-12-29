# Forgust's own runner (ghcr.io/forgust-dev/forgust-runner), released with
# Forgust under the same version. Built from the repository's root:
#   docker build -f crates/forgust-runner/Dockerfile -t forgust-runner:local .
# Both binaries are static (musl): the step agent is copied into every job's
# container, whatever its image, so it can't depend on that image's libc.
#
# Run it with the engine's socket and a config volume:
#   docker run -d --name forgust-runner \
#     -v /var/run/docker.sock:/var/run/docker.sock \
#     -v forgust-runner:/etc/forgust-runner ghcr.io/forgust-dev/forgust-runner run
# (`register --url … --token …` first, with the same volume). It runs as root
# by default: the engine's socket is root's on most hosts. With rootless
# Podman, mount the user's socket and run with `--user` as that user.
FROM rust:1.101-alpine@sha256:8d4d01b8a90fa378730b35ca7a07c6dae02c95a3b4ca5e4905807206f26ae997 AS build
ARG BUILDKIT_SBOM_SCAN_STAGE=true
RUN apk add --no-cache musl-dev
WORKDIR /src
ENV CARGO_TERM_COLOR=never CARGO_PROFILE_RELEASE_STRIP=true CARGO_PROFILE_RELEASE_LTO=thin
# the workspace's manifests (cargo reads them all); only the runner is built
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY bench bench
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p forgust-runner -p forgust-runner-agent \
 && cp target/release/forgust-runner target/release/forgust-runner-agent /usr/local/bin/

# The Node that runs JavaScript actions (ADR-0029 amendment 9): Node 24 for
# the image's architecture, `bin/node` of its glibc and its musl builds. The
# musl build gets Alpine's libstdc++ and libgcc_s beside it (RUNPATH), so it
# runs on a bare Alpine image too, and so do the `node` processes an action
# starts. A new Node: the version and the four checksums of its tarballs
# (nodejs.org's SHASUMS256.txt; unofficial-builds.nodejs.org's for arm64 musl).
FROM alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e AS node
ARG TARGETARCH
ARG NODE_VERSION=24.24.0
ARG NODE_AMD64=e18f625c59096773a08eabc889e41a9b44a265478ca3ad36441b66f8216dde17
ARG NODE_ARM64=1d72b6c0f94bed300f455af7a57c373b1b899cf6768c51176b336a200db5de31
ARG NODE_AMD64_MUSL=7b35d1d9da56face34504facaebbcdc8118cfcd691d20ae7cf23eeffac6fa595
ARG NODE_ARM64_MUSL=3f0a3885bf3c93db5500486815ea373998a29321d3db85dd87e332509deff91a
RUN apk add --no-cache curl xz libstdc++ patchelf
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) arch=x64; glibc=$NODE_AMD64; musl=$NODE_AMD64_MUSL; \
             musl_url=https://nodejs.org/dist/v$NODE_VERSION/node-v$NODE_VERSION-linux-x64-musl.tar.xz ;; \
      arm64) arch=arm64; glibc=$NODE_ARM64; musl=$NODE_ARM64_MUSL; \
             musl_url=https://unofficial-builds.nodejs.org/download/release/v$NODE_VERSION/node-v$NODE_VERSION-linux-arm64-musl.tar.xz ;; \
      *) echo "no Node for $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    curl -fsSLo glibc.tar.xz "https://nodejs.org/dist/v$NODE_VERSION/node-v$NODE_VERSION-linux-$arch.tar.xz"; \
    curl -fsSLo musl.tar.xz "$musl_url"; \
    echo "$glibc  glibc.tar.xz" | sha256sum -c -; \
    echo "$musl  musl.tar.xz" | sha256sum -c -; \
    mkdir -p /node/glibc/bin /node/musl/bin /node/musl/lib; \
    tar -xJOf glibc.tar.xz "node-v$NODE_VERSION-linux-$arch/bin/node" > /node/glibc/bin/node; \
    tar -xJOf musl.tar.xz "node-v$NODE_VERSION-linux-$arch-musl/bin/node" > /node/musl/bin/node; \
    cp -L /usr/lib/libstdc++.so.6 /usr/lib/libgcc_s.so.1 /node/musl/lib/; \
    patchelf --set-rpath '$ORIGIN/../lib' /node/musl/bin/node; \
    chmod 755 /node/glibc/bin/node /node/musl/bin/node; \
    /node/musl/bin/node -e 'process.exit(process.version === "v'"$NODE_VERSION"'" ? 0 : 1)'; \
    echo "$NODE_VERSION" > /node/VERSION; \
    rm glibc.tar.xz musl.tar.xz

# Node alone, for the runner's tests (`--target node-dir --output type=local`)
FROM scratch AS node-dir
COPY --from=node /node /

# The runner of a host without Docker (the shell executor), unpacked
# anywhere for `forgust-runner install`, or into /usr/local: both binaries, and the
# glibc Node where the runner looks for it. The release adds its version to
# the name, as the window that adds a runner asks for it (Runners.tsx's
# `installCommand`). No entry for bin/ nor
# lib/: they are the host's, unpacking must not change their owner or mode.
FROM build AS host
COPY --from=node /node/VERSION /host/lib/forgust-runner/node/
COPY --from=node /node/glibc /host/lib/forgust-runner/node/glibc
RUN mkdir /host/bin /dist \
 && cp /usr/local/bin/forgust-runner /usr/local/bin/forgust-runner-agent /host/bin/ \
 && tar -czf "/dist/forgust-runner-linux-$(uname -m).tar.gz" -C /host \
      bin/forgust-runner bin/forgust-runner-agent lib/forgust-runner

# What a release attaches: the binaries, the agent to go next to the runner,
# and that archive of both (`--target dist --output type=local`)
FROM scratch AS dist
COPY --from=build /usr/local/bin/forgust-runner /usr/local/bin/forgust-runner-agent /
COPY --from=host /dist /

FROM alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e
# the system's authorities: self-hosted instances often use an internal CA;
# git for the projects' mirrors and for checkouts in images without git ([docker] git_image)
RUN apk upgrade --no-cache \
 && apk add --no-cache ca-certificates tini git git-lfs
# the agent next to the runner: where the runner looks for it
COPY --from=build /usr/local/bin/forgust-runner /usr/local/bin/forgust-runner-agent /usr/local/bin/
# where the runner looks for it (`node_dir`)
COPY --from=node /node /usr/local/lib/forgust-runner/node
VOLUME /etc/forgust-runner
ENTRYPOINT ["/sbin/tini", "--", "/usr/local/bin/forgust-runner"]
CMD ["run"]
