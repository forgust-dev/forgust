# The AI review job's image, released with Forgust under the same version
# (ghcr.io/forgust-dev/forgust-reviewer). Built from the repository's root:
#   docker build -f crates/forgust-reviewer/Dockerfile -t forgust-reviewer:local .
# Alpine, git (to diff the runner's clone), the system's certificate authorities,
# the forgust-review binary (with pr-agent's prompts built in: their licence is
# in /usr/share/licenses/forgust-reviewer) and a shell: a job's steps run
# through one, so the image has no entrypoint of its own.
FROM rust:1.101-alpine@sha256:8d4d01b8a90fa378730b35ca7a07c6dae02c95a3b4ca5e4905807206f26ae997 AS build
ARG BUILDKIT_SBOM_SCAN_STAGE=true
RUN apk add --no-cache musl-dev
WORKDIR /src
ENV CARGO_TERM_COLOR=never CARGO_PROFILE_RELEASE_STRIP=true CARGO_PROFILE_RELEASE_LTO=thin
# the workspace's manifests (cargo reads them all); only the reviewer is built
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY bench bench
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p forgust-reviewer \
 && cp target/release/forgust-review /usr/local/bin/forgust-review

FROM alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e
RUN apk upgrade --no-cache \
 && apk add --no-cache git ca-certificates \
 && adduser -D -u 10001 reviewer
COPY --from=build /usr/local/bin/forgust-review /usr/local/bin/forgust-review
COPY crates/forgust-reviewer/prompts/LICENSE /usr/share/licenses/forgust-reviewer/pr-agent-prompts.LICENSE
USER reviewer
CMD ["forgust-review"]
