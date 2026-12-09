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
FROM rust:1.99-alpine@sha256:44819b27be4c97b0e4d7203bd2e02c4820f97700211b6a37fb4c246a2de59383 AS build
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

FROM alpine:3.25@sha256:69447917796609cfd4bc55d0e4989e311549510ca3c5ee4eb768e25dce5f78bc
# the system's authorities: self-hosted instances often use an internal CA
RUN apk upgrade --no-cache \
 && apk add --no-cache ca-certificates tini
# the agent next to the runner: where the runner looks for it
COPY --from=build /usr/local/bin/forgust-runner /usr/local/bin/forgust-runner-agent /usr/local/bin/
VOLUME /etc/forgust-runner
ENTRYPOINT ["/sbin/tini", "--", "/usr/local/bin/forgust-runner"]
CMD ["run"]
