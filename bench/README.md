# Benchmarks

`bench/run.sh` starts a release server on a scratch database, loads the fixtures
(a 2,000-file repo with a 1,000-file merge request and 2,000 issues, and a 1M-ref
repo; linux and chromium bundles when provided), and runs `forgust-bench run`:

- **single** profile: 20 warm-up requests, then 200 measured, per target;
- **concurrent** profile: 32 clients for 20 s per target;
- p50/p95/max per target, plus the first (cold-cache) request;
- **regression gate**: fail when a p95 is more than 15 % (and more than 5 ms) above
  the stored baseline; `UPDATE_BASELINE=1` writes a new baseline.

The targets are the pages of a repository (tree, README, highlighted file, commit,
blame, history, file finder, compare), code search, the merge request list, page and
diff, the issue list and page, the instance search (projects, issues and merge
requests by title), and Git over HTTP on the 1M-ref repo (`ls-refs`, a fetch with
nothing new, a push of one branch).

The 1M-ref repo holds a forge's refs: a million of its own (`refs/keep-around/`, as merge
requests and pipelines leave behind), hidden from clients, and 10,000 branches. A
million branches would time git rather than Forgust: every push lists all the refs it
can see and checks the new objects against them, 1.9 s with git 2.47 on a local disk
whatever the refs' format (files or reftable), against 73 ms with them hidden.

With `LINUX_BUNDLE`, code search is also timed in linux (about 100,000 files): text few
files have, text thousands have, and a regular expression. The bundle must hold the
full history or a single commit: a push from a shallow clone is refused.

HTTP timings are taken by the client over loopback, a close proxy for the
server-side span timings ADR-0008 names. Git targets (1M refs) are timed around the
`git` command, so they include client start-up.

See `HOST.md` for the machine the targets are enforced on.

## Runners

`bench/runners.sh` runs pipelines of a few typical shapes on the Forgust runner
(`.forgust/workflows`, Docker executor) against a release server, and writes
`bench/results/runners-<time>.json` with a table on stdout (`forgust-bench runners`,
`bench/src/runners.rs`).

| Scenario | What it runs |
| --- | --- |
| `echo` | One job that prints a line: the fixed cost of a job |
| `fanout` | 20 jobs of `sleep 2` at once, on `SLOTS` slots (8) |
| `chain` | Four jobs in a row, each passing a 10 MiB artifact to the next |
| `cache` | One job with a 200 MiB cache (incompressible), made on a miss |
| `build` | `cargo build` of a small web service (axum, tokio, serde, clap, regex…), `target/` and Cargo's downloads cached; each warm run changes the app |
| `checkout` | One job in a repository of 2,000 files and 200 commits |

Each scenario runs **cold** (a new project, so no caches or kept clone, and the job
images removed, so the first pull is real) and **warm** (one project primed by a
pipeline that isn't counted, then new commits, with images and caches in place). One
pipeline runs at a time. Times come from the server's records of each pipeline and
job: pipeline created → finished, each job's pick-up (queued → claimed) and run
(claimed → finished), push → pipeline finished (the client's clock when it pushes,
the server's when the pipeline ends, on one host), and each phase the runner reports
(`image_pull`, `container_start`, `cache_restore`…). The script also prints the
runner's peak memory.

The job images (alpine with git, rust with git) come from a local registry; the runner
uses the host network and `if-not-present` pulls, and checks out at depth 1.

```sh
BENCH_DATABASE_URL=postgres://forgust:forgust@localhost:5440/forgust bench/runners.sh
ONLY=echo,cache COLD=1 WARM=3 bench/runners.sh    # a subset
```

The server's data, the runner's caches and the repositories go under `target/`
(`BENCH_WORK_DIR`), with `TMPDIR` inside it: the `build` scenario's caches need about
15 GB, more than a `/tmp` in memory holds. The `build` scenario fetches its crates
from crates.io, so its cold runs depend on the network. `psql` comes from the
`postgres:17` image when it isn't installed. There is no regression gate: a shared
machine is too noisy for one; see `HOST.md`.

### Against gitlab-runner (2026-12-13, historical)

Before the server dropped gitlab-runner (#196), this benchmark also ran the same
pipelines, written as `.gitlab-ci.yml`, on stock gitlab-runner v19.5.3 against the same
server. That side can't run any more; these are its last results, kept as a record.

On the development VM of `HOST.md` (12 vCPU, 15 GB, Docker 29.10.1), 8 slots each.
gitlab-runner got the settings that favour it: one host directory for its caches
shared by all slots, `request_concurrency` equal to the slots, `check_interval` 1 s,
the server's long poll, and its helper image pulled beforehand. Median push →
pipeline done, in seconds; gitlab-runner and "after" from one run
(`baselines/runners-dev-host.json`), "before" (the Forgust runner without the
`perf` commits of 2026-12-13: a cache stays on its runner when no other runner could
take the project's jobs, `7fc1fe86`; one job network per runner, `2d776f8d`; a shared
cache goes up after the job's result, `84f96cef`; caches and artifacts out through
Docker's archive API, `107e5cf6`) from a run of its own the same day
(`baselines/runners-dev-host-before-fixes.json`, its end times read by polling every
25 ms rather than from the server).

| Scenario | Warm: gitlab-runner | before | after | Cold: gitlab-runner | before | after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `echo` | 4.8 | 1.7 | **1.4** | 14.5 | 11.5 | **1.9** |
| `fanout` | 41.2 | 15.9 | **16.1** | 43.0 | 20.4 | **19.6** |
| `chain` | 26.9 | 11.7 | **8.7** | 31.5 | 11.6 | **11.7** |
| `cache` | 7.2 | 7.1 | **2.9** | 10.5 | 8.7 | **3.6** |
| `build` | 9.7 | 14.8 | **5.4** | 24.1 | 32.8 | **18.2** |
| `checkout` | 5.8 | 2.0 | **2.0** | 6.5 | 3.6 | 7.2 |

Peak memory: gitlab-runner 95 MiB, the Forgust runner 372 MiB before and 189 MiB
after. Pick-up (job queued → claimed) was 10–50 ms for both: the difference was what
each runner does around a job.

- **Saving a cache** was the slowest part: tars left the job's container through
  Docker's stdout stream, about 80 MB/s here; they now leave through the archive
  API (about 1.6 GB/s): 9.2 s → 1.1 s for the warm `build` cache (630 MB, 155 MB
  compressed).
- **Removing a job's container and workspace** (up to 2.7 s for a big workspace)
  happens after its result is reported; since these runs, its slot is free once its
  containers are gone, not once its workspace is. When the
  database shares the disk with Docker, as here, the next job's claim can wait on
  that removal: a few warm `cache` and `build` pick-ups took 0.1–0.4 s.
- **A cache stays on its runner** when no other runner could take the project's
  jobs, as in this benchmark: no upload to the server. When another runner could,
  the upload goes on after the job's result, the job's token taking that cache
  upload for 10 minutes more: it isn't measured here.
- **Cold runs** depend on the image pull, which varied from 1 to 9 s between runs
  on this machine for the same 20 MB image (gitlab-runner's cold `echo` here, the
  Forgust runner's cold `checkout`); the first container of a freshly pulled image
  also takes longer to start (`container_start`). Compare warm runs.
- Both runners used the host network, so the shared job network (no network to
  create per job, 0.1–0.3 s in Docker's default setup) was not measured.
