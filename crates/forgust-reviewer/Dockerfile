# The AI review job's image, released with Forgust under the same version
# (ghcr.io/forgust-dev/forgust-reviewer). Built from the repository's root:
#   docker build -f crates/forgust-reviewer/Dockerfile -t forgust-reviewer:local .
# Python with pr-agent (pinned with its dependencies, by hash, in requirements.txt:
# see the README to update it), git (to diff the runner's clone), the system's
# certificate authorities, the forgust-review binary, and a shell: GitLab
# Runner's Docker executor runs a job's script through one, so the image has no
# entrypoint of its own.
FROM rust:1.100-alpine@sha256:18f976945a72e7862f00f6aa3b3c96e4abb0db4316dbb098498b0eb1b936c915 AS build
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

FROM python:3.12-slim@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016
ENV PYTHONDONTWRITEBYTECODE=1 PIP_DISABLE_PIP_VERSION_CHECK=1 PIP_NO_CACHE_DIR=1
COPY crates/forgust-reviewer/requirements.txt /tmp/requirements.txt
# What pr-agent installs but never runs here is removed in the same layer
# (about 370 MB on disk): LiteLLM's web UI, the AWS, Hugging Face, Langfuse
# and Anthropic libraries (LiteLLM calls OpenAI-compatible endpoints over
# HTTP), gunicorn, and the bytecode (`--no-compile`: a job starts about 2 s
# slower). The import check fails the build when a new pr-agent needs one.
RUN apt-get update \
 && apt-get upgrade -y \
 && apt-get install -y --no-install-recommends git ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && pip install --no-compile --require-hashes --only-binary=:all: -r /tmp/requirements.txt \
 && rm /tmp/requirements.txt \
 && site=$(python3 -c 'import sysconfig; print(sysconfig.get_path("purelib"))') \
 && rm -rf "$site/litellm/proxy/_experimental" \
 && for p in anthropic boto3 botocore s3transfer gunicorn hf_xet huggingface_hub langfuse tokenizers; do \
      rm -rf "$site/$p" "$site/$p"-*.dist-info; \
    done \
 && LITELLM_LOCAL_MODEL_COST_MAP=True LITELLM_TELEMETRY=False python3 -c 'import pr_agent.cli, pr_agent.agent.pr_agent, litellm' \
 && pip uninstall -y pip \
 && useradd -m -u 10001 reviewer
COPY --from=build /usr/local/bin/forgust-review /usr/local/bin/forgust-review
USER reviewer
CMD ["forgust-review"]
