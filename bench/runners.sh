#!/usr/bin/env bash
# Runner benchmark: pipelines of a few typical shapes on the Forgust runner
# (`.forgust/workflows`) with the Docker executor, against a release server on a
# scratch database, cold and warm (see bench/src/runners.rs).
#
#   BENCH_DATABASE_URL   admin URL of a Postgres the script may create databases in
#                        (default postgres://forgust:forgust@localhost:5432/forgust)
#   SLOTS                jobs at once on the runner (default 8)
#   COLD, WARM           runs per scenario (default 3 and 10)
#   BENCH_WORK_DIR       where the server data, caches and repositories go (default
#                        target/; the build scenario needs about 15 GB)
#   ONLY                 a comma-separated subset of the scenarios
#   BENCH_TRACES         a directory to keep every job's log in, and the server's and
#                        the Forgust runner's
#
# The job images come from a local registry (so a cold pull doesn't depend on the
# internet; the build scenario still fetches its crates from crates.io); the runner
# uses the host network, `if-not-present` pulls and SLOTS jobs at once. Its agent is
# built beforehand: it is part of the runner, not of the job.
set -euo pipefail
cd "$(dirname "$0")/.."

ADMIN_URL=${BENCH_DATABASE_URL:-postgres://forgust:forgust@localhost:5432/forgust}
SLOTS=${SLOTS:-8}
DB=forgust_bench_runners_$$
PORT=${BENCH_PORT:-18998}
REG_PORT=${BENCH_REGISTRY_PORT:-5001}
REG=127.0.0.1:$REG_PORT
TAG=bench-runners-$$
BIN=target/release
AGENT_TRIPLE=$(uname -m)-unknown-linux-gnu

cargo build -q --release -p forgust-server -p forgust-runner -p forgust-bench
# the step agent goes into job containers: static
cargo rustc -q --release -p forgust-runner-agent --bin forgust-runner-agent --target "$AGENT_TRIPLE" \
  --target-dir target/agent-bench -- -C target-feature=+crt-static
AGENT=$PWD/target/agent-bench/$AGENT_TRIPLE/release/forgust-runner-agent

# shellcheck source=bench/lib.sh
source bench/lib.sh

mkdir -p target
WORK=$(mktemp -d -p "${BENCH_WORK_DIR:-$PWD/target}" bench-runners.XXXXXX)
# spooled uploads and downloads too: /tmp may be small, or in memory
export TMPDIR=$WORK/tmp
mkdir -p "$TMPDIR"
cleanup() {
  set +e
  if [[ -n "${BENCH_TRACES:-}" ]]; then
    mkdir -p "$BENCH_TRACES" && cp "$WORK/server.log" "$WORK/forgust-runner.log" "$BENCH_TRACES/" 2>/dev/null
  fi
  kill "${FORGUST_RUNNER:-0}" 2>/dev/null && wait "${FORGUST_RUNNER:-0}" 2>/dev/null
  docker rm -f "$TAG-registry" >/dev/null 2>&1
  docker buildx rm "$TAG-builder" >/dev/null 2>&1
  docker image rm -f "$REG/bench/git:1" "$REG/bench/rust:1" >/dev/null 2>&1
  bench_stop
  rm -rf "$WORK"
}
trap cleanup EXIT
bench_db

# images: built by a BuildKit container of our own straight into a local registry, so
# the engine holds none of their layers and a cold run's pull is real
docker pull -q registry:2 >/dev/null
docker run -d --name "$TAG-registry" -p "$REG:5000" registry:2 >/dev/null
printf '[registry."%s"]\n  http = true\n' "$REG" > "$WORK/buildkitd.toml"
docker buildx create --name "$TAG-builder" --driver docker-container --driver-opt network=host \
  --buildkitd-config "$WORK/buildkitd.toml" >/dev/null
image() { printf 'FROM %s\nRUN apk add --no-cache git\n' "$1" | docker buildx build -q --builder "$TAG-builder" \
  --output "type=image,name=$REG/$2,push=true,registry.insecure=true" - >/dev/null; }
image alpine:3.22 bench/git:1
image rust:1.92-alpine bench/rust:1

# the server
bench_server
FR_TOKEN=$(call -X POST "$API/admin/runners" -d '{"description":"bench forgust-runner"}' | json token)

# the Forgust runner, beside its agent
mkdir -p "$WORK/fr"
cp target/release/forgust-runner "$WORK/fr/" && cp "$AGENT" "$WORK/fr/"
"$WORK/fr/forgust-runner" --config "$WORK/fr/config.toml" register --url "http://127.0.0.1:$PORT" --token "$FR_TOKEN" --name bench >/dev/null
FORGUST_RUNNER_DOCKER__SLOTS=$SLOTS FORGUST_RUNNER_DOCKER__NETWORK_MODE=host FORGUST_RUNNER_DOCKER__PULL_POLICY=if-not-present \
  FORGUST_RUNNER_CACHE__DIR="$WORK/fr-cache" FORGUST_RUNNER_LOG=warn \
  "$WORK/fr/forgust-runner" --config "$WORK/fr/config.toml" run > "$WORK/forgust-runner.log" 2>&1 &
FORGUST_RUNNER=$!
sleep 3

OUT=bench/results/runners-$(date -u +%Y%m%dT%H%M%SZ).json
ARGS=(--url "http://127.0.0.1:$PORT" --token "$TOKEN" --git-image "$REG/bench/git:1" --rust-image "$REG/bench/rust:1"
  --cold "${COLD:-3}" --warm "${WARM:-10}" --work "$WORK/repos" --out "$OUT"
  --host "$(uname -n), $(nproc) CPU, $(free -g | awk '/Mem:/{print $2}') GB; $SLOTS slots")
[[ -n "${ONLY:-}" ]] && ARGS+=(--only "$ONLY")
$BIN/forgust-bench runners "${ARGS[@]}" || { tail -20 "$WORK/server.log" "$WORK/forgust-runner.log"; exit 1; }

# peak memory of the runner process
echo "peak memory: forgust-runner $(awk '/VmHWM/{printf "%.0f MiB", $2/1024}' "/proc/$FORGUST_RUNNER/status" 2>/dev/null || echo unknown)"
