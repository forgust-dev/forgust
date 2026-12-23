# syntax=docker/dockerfile:1.7
# Forgust: one binary + the web UI. Runtime needs git >= 2.45.3; the
# image has its own, built from its release (the `git` stage).
#
# Base images are pinned by digest (Dependabot moves the tag and the digest
# together). The image's SBOM (`docker buildx build --sbom=true`) lists the
# Debian packages of the final stage and the crates in the binary, which
# cargo-auditable records there; BUILDKIT_SBOM_SCAN_STAGE adds one more SBOM
# per build stage, for the npm packages and the toolchains.

# git's release and the checksum of its .tar.xz, from
# https://mirrors.edge.kernel.org/pub/software/scm/git/sha256sums.asc: moved by
# hand, together. CI's git-3 job reads both here; advisories.yml says each week
# whether a newer one is out (no SBOM or scanner sees a git built from source).
ARG GIT_VERSION=2.98.0
ARG GIT_SHA256=e47d8a27b093a7f1c3bb7dd0b11af9a9f187b14b62349033f45e7e3c7ad15725

FROM node:26.15-trixie-slim@sha256:a74d637856659a6f5bb7e8e815a0c9c0be1901711ae0d0279c1e8a53e8d0c27e AS web
ARG BUILDKIT_SBOM_SCAN_STAGE=true
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

FROM rust:1.100-trixie@sha256:df62ac7989cb1de3fe91497ed50fdb5148534baafcb75bdabef0a5f7b965f7a2 AS rust

# Debian's git gets its security fixes late, and is releases behind. The image has
# the headers of curl, zlib and PCRE2; what Forgust doesn't use is left out.
FROM rust AS git
ARG GIT_VERSION
ARG GIT_SHA256
WORKDIR /src
RUN curl -fsSL --retry 3 -o git.tar.xz "https://mirrors.edge.kernel.org/pub/software/scm/git/git-${GIT_VERSION}.tar.xz" \
 && echo "${GIT_SHA256}  git.tar.xz" | sha256sum -c - \
 && tar -xJf git.tar.xz --strip-components=1 \
 && make -j"$(nproc)" prefix=/usr/local DESTDIR=/out CFLAGS="-O2 -fstack-protector-strong -D_FORTIFY_SOURCE=3" \
      USE_LIBPCRE=1 NO_EXPAT=1 NO_GETTEXT=1 NO_PERL=1 NO_PYTHON=1 NO_RUST=1 NO_TCLTK=1 INSTALL_SYMLINKS=1 \
      INSTALL_STRIP=-s install

FROM rust AS build
ARG BUILDKIT_SBOM_SCAN_STAGE=true
# writes the dependency list into the binary: SBOM and vulnerability scanners read it
ARG CARGO_AUDITABLE=0.7.7
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install --locked cargo-auditable@${CARGO_AUDITABLE}
WORKDIR /src
ENV SQLX_OFFLINE=true CARGO_TERM_COLOR=never
COPY Cargo.toml Cargo.lock ./
COPY .sqlx .sqlx
COPY crates crates
COPY bench bench
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo auditable build --release --locked -p forgust-server \
 && cp target/release/forgust /usr/local/bin/forgust

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
# upgrade: security fixes Debian published after the pinned base image was built.
# PostgreSQL's client from its own repository, of the newest version Forgust supports: pg_dump and
# pg_restore read and restore every older server (17 to 19); Debian's own is 17's, which a newer
# server refuses
RUN apt-get update \
 && apt-get upgrade -y \
 && apt-get install -y --no-install-recommends ca-certificates libcurl4t64 libpcre2-8-0 postgresql-common tini zlib1g \
 && /usr/share/postgresql-common/pgdg/apt.postgresql.org.sh -y \
 && apt-get install -y --no-install-recommends postgresql-client-19 \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --home /var/lib/forgust --create-home --uid 10001 forgust
COPY --from=git /out/usr/local /usr/local
# the git that runs is this one, with every library it needs
ARG GIT_VERSION
RUN test "$(git --version)" = "git version ${GIT_VERSION}" \
 && ! ldd "$(command -v git)" "$(git --exec-path)/git-remote-http" | grep "not found"
COPY --from=build /usr/local/bin/forgust /usr/local/bin/forgust
COPY --from=web /src/web/dist /usr/share/forgust/web
ENV FORGUST_SERVER__DATA_DIR=/var/lib/forgust \
    FORGUST_SERVER__STATIC_DIR=/usr/share/forgust/web \
    FORGUST_SERVER__LISTEN=0.0.0.0:8080 \
    FORGUST_SERVER__SSH_LISTEN=0.0.0.0:2222 \
    FORGUST_TELEMETRY__LOG_FORMAT=json
USER forgust
VOLUME /var/lib/forgust
EXPOSE 8080 2222
HEALTHCHECK --interval=30s --timeout=3s CMD ["/usr/local/bin/forgust", "health"]
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/forgust"]
CMD ["serve"]
