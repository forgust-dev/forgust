# What the micro-VM executor needs beside the runner, x86_64 only for now: the
# guest's kernel, Cloud Hypervisor and pasta, all static. From this folder:
#   docker buildx build --output type=local,dest=DIR .     # DIR is [microvm] bin_dir
# `--target dist` gives the archive a release attaches, for /usr/local.
# A new version: its number (or commit) and its checksum.
ARG KERNEL=6.18.67
ARG PASTA_VERSION=2026_12_04
ARG PASTA_COMMIT=a39d958da8eb1ca6b582648f328408623f0a04e4
ARG CLOUD_HYPERVISOR=v55.0

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS tools
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      build-essential flex bison bc libelf-dev libssl-dev cpio xz-utils curl ca-certificates python3 git >/dev/null

FROM tools AS kernel
ARG KERNEL
ARG KERNEL_SHA256=5101aecb9198c8153f6915b5f5186333b8e5f01b7f19ae465f39c14dc3a0a54c
WORKDIR /src
RUN curl -fsSLo linux.tar.xz "https://cdn.kernel.org/pub/linux/kernel/v${KERNEL%%.*}.x/linux-$KERNEL.tar.xz" \
 && echo "$KERNEL_SHA256  linux.tar.xz" | sha256sum -c - && tar xf linux.tar.xz --strip-components=1 && rm linux.tar.xz
COPY kernel.config /kernel.config
# an option that did not stick misses what it depends on
RUN make -s x86_64_defconfig && make -s kvm_guest.config \
 && scripts/kconfig/merge_config.sh -m .config /kernel.config >/dev/null && make -s olddefconfig \
 && grep -E '^CONFIG_' /kernel.config | while read -r o; do \
      grep -qxF "$o" .config || { echo "not applied: $o" >&2; exit 1; }; done
RUN make -s -j"$(nproc)" vmlinux

FROM tools AS pasta
ARG PASTA_VERSION PASTA_COMMIT
WORKDIR /src
# a commit is its own checksum
RUN git init -q && git fetch -q --depth=1 https://passt.top/passt "$PASTA_COMMIT" && git checkout -q FETCH_HEAD \
 && make -s static VERSION="$PASTA_VERSION" && mkdir /out \
 && for p in pasta pasta.avx2; do [ ! -e "$p" ] || cp -L "$p" /out/; done && /out/pasta --version | head -1

FROM tools AS parts
ARG KERNEL PASTA_VERSION PASTA_COMMIT CLOUD_HYPERVISOR
ARG CLOUD_HYPERVISOR_SHA256=ce7133bf535ed5a4e2a63ea1f26025445a5b1241f73ddfb81ff2fbcb2e803a59
WORKDIR /parts
RUN curl -fsSLo cloud-hypervisor \
      "https://github.com/cloud-hypervisor/cloud-hypervisor/releases/download/$CLOUD_HYPERVISOR/cloud-hypervisor-static" \
 && echo "$CLOUD_HYPERVISOR_SHA256  cloud-hypervisor" | sha256sum -c - && chmod 755 cloud-hypervisor
COPY --from=kernel /src/vmlinux ./
COPY --from=kernel /src/.config vmlinux.config
COPY --from=pasta /out/ ./
COPY SOURCES ./
RUN sed -i "s/@KERNEL@/$KERNEL/g; s/@PASTA_VERSION@/$PASTA_VERSION/g; s/@PASTA_COMMIT@/$PASTA_COMMIT/g; s/@CLOUD_HYPERVISOR@/$CLOUD_HYPERVISOR/g" SOURCES \
 && ! grep @ SOURCES

FROM parts AS archive
RUN mkdir -p /root/lib /dist && cp -r /parts /root/lib/forgust-runner-microvm \
 && tar -czf /dist/forgust-runner-microvm-linux-x86_64.tar.gz --owner=0 --group=0 -C /root lib/forgust-runner-microvm

FROM scratch AS dist
COPY --from=archive /dist /

FROM scratch
COPY --from=parts /parts /
