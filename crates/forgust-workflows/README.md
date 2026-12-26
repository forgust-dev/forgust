# forgust-workflows

`.forgust/workflows` is Forgust's own CI format. It runs on Forgust runners
([forgust-runner](../forgust-runner/README.md)).

## Runners

Workflows run on Forgust runners: "Add a runner", in Admin > Runners (or in
a group's or project's CI/CD settings), gives the command to paste on its
machine.

A job with an image runs in a container (the Docker executor). A job
without one, with `runs-on:` tags, runs on the shell of a host runner that
carries them (added as one whose jobs run on the machine itself, its shell
executor: no container, no isolation, trusted code only), and only there: a
host runner never gets a job with an image, and a
runner without a shell executor never gets one without. Such a job has no
services, and Docker actions fail in it; everything else (checkout,
caches, artifacts, functions, composite and JavaScript actions) works as
in a container.

Forgust's own pipelines (built-in Renovate, security scanning, SBOMs, AI
review) are workflows Forgust writes itself: they run on the instance's
runners. The Smart View's maps are no pipeline: the server makes them.

A commit without a workflow file has no CI (a `.gitlab-ci.yml` is an
ordinary file).

To try a job before pushing, run it on your machine:
`forgust-runner exec .forgust/workflows/ci.yml --job test`
([forgust-runner](../forgust-runner/README.md#run-a-job-here)).

## Checking a workflow

A Forgust server gives the format's JSON schema at
`/-/schemas/workflow.json`. Editors that read it complete the keys, explain
them and mark mistakes; the ones that use yaml-language-server (VS Code's
YAML extension, Neovim, Zed…) take it from a line at the top of the file:

```yaml
# yaml-language-server: $schema=https://forgust.example.com/-/schemas/workflow.json
```

Pipelines > Check workflows shows what is wrong in a branch's workflows, and
in a change as it is typed. `POST /api/v1/projects/{id}/workflow_lint` says
the same to scripts: of a `ref`'s files, or of a `content` that isn't
committed. Both read a file as a pipeline does, run nothing, and warn when an
`on: workflow` names a workflow the branch doesn't have. What depends on the
event, the variables or the commit's files is only known when a pipeline is
created.

## Files

Each `.yml` or `.yaml` file directly in `.forgust/workflows/` is one
workflow; anything else there (subfolders, a README) is ignored. Every
workflow the event triggers becomes a pipeline of its own, named after the
workflow. A file that doesn't read, or a workflow that doesn't plan, still
makes a failed pipeline with the error at its line and column, under its
`name:` as long as the file is YAML. Keys that
come in a later version, and GitLab or GitHub keys with a Forgust
equivalent, are errors that say what to write instead; nothing is ignored
silently.

```yaml
name: ci
on:
  push:
    branches: [main]
  merge_request:
    branches: [main]
env:
  CARGO_TERM_COLOR: always
defaults:
  image: rust:1.92
jobs:
  test:
    runs-on: [docker]
    services:
      db:
        image: postgres:17
        env: { POSTGRES_PASSWORD: pw }
        health: { cmd: pg_isready -U postgres }
    env:
      DATABASE_URL: postgres://postgres:pw@db/postgres
    steps:
      - run: cargo test --locked
  lint:
    matrix:
      toolchain: [stable, beta]
    image: rust:${{ matrix.toolchain }}
    steps:
      - name: Clippy
        run: cargo clippy -- -D warnings
  deploy:
    needs: [test, lint]
    if: github.ref == 'refs/heads/main'
    when: manual
    checkout: { depth: 1 }
    steps:
      - run: ./deploy.sh
    after:
      - run: ./notify.sh
```

### The workflow

| Key | |
|---|---|
| `name` | The pipelines' name; the file's name without `.yml` by default. |
| `on` | The events that start it (below). |
| `if` | A condition, evaluated when the pipeline is created, from what a job's `if:` reads but `matrix` and the status functions: false makes no pipeline, as when every job's `if:` is false. It comes after `on:` and its filters. |
| `env` | Variables for every job. |
| `defaults` | `image`, `runs-on`, and `run: { shell, working-directory }` for every job. |
| `concurrency` | A group's name, or `{ group, cancel-in-progress }`: one pipeline of the group runs at a time in the project. A new one waits while another runs, and replaces one that was waiting (it's canceled); with `cancel-in-progress: true` it cancels the others and runs. It never cancels a merge train's pipeline, or one its user may not cancel (a protected branch's): it waits for those. A group whose name comes out empty is an error. A pipeline that ended, or was left with only a manual job, takes the group again when a job of it is retried, played or starts after its delay: it waits while another one runs, canceling none (an environment's stop job runs at once). |
| `jobs` | The jobs, by id (at most 256). |

There are no stages: a job starts when the jobs in its `needs:` are done,
and jobs without `needs:` start at once.

### Events (`on:`)

| Event | Starts the workflow on | Filters |
|---|---|---|
| `push` | a push to a branch, or of a tag when it has tag filters | `branches`, `branches-ignore`, `tags`, `tags-ignore`, `paths`, `paths-ignore` |
| `tag` | a pushed tag (any, without filters); the pipelines of a protected tag get the protected variables, as a protected branch's | `tags`, `tags-ignore` |
| `merge_request` | a merge request opened, updated or reopened | `branches` (its target), `branches-ignore`, `paths`, `paths-ignore`, `types` (`opened`, `updated`, `reopened`) |
| `manual` | Run pipeline, in the web, whose form asks for the inputs of the workflow it runs, and the schedules made in Pipelines > Schedules, whose form asks the same (a schedule runs one workflow, or all that run by hand) | `inputs` (`type`: `string`, `boolean`, `number`, `choice`; `description`, `required`, `default`, `options`) |
| `api` | reserved for pipelines created through the API: nothing creates them yet | none |
| `workflow` | the end of another workflow's pipeline, for the same commit | `workflows` (their names; required), `conclusions` (`success`, `failure`, `cancelled`; all without it) |
| `schedule` | its times, on the default branch | a list of `{ cron, timezone }` (5-field cron; `UTC` by default) or cron lines |

`on: push` alone, or `on: [push, merge_request]`, takes every branch and no
tag: `on: [push, tag]` takes both.
A commit whose message says `[skip ci]` (or `[ci skip]`, `[no ci]`,
`[skip actions]`, `[actions skip]`, in any case) starts no pipeline for its
push or its merge request. A merge train still tests it; without merge
request workflows, a car whose latest commit says so leaves the train, since
no pipeline would test it.
The default branch's `schedule:` lines are schedules of the project
(Pipelines > Schedules lists them): each runs its own workflow, as the person
who pushed the line, and changes with the file only.

```yaml
name: Deploy
on:
  workflow: { workflows: [CI], conclusions: [success] }
if: github.ref_name == 'main'
```

`on: workflow` starts a pipeline once the pipeline of a workflow it names has
ended: on its commit, its branch or tag and its merge request, as the same
person, with the same rights. The file is read at that commit too (GitHub's
`workflow_run` reads the default branch's).

- It starts once per pipeline and conclusion: a job played or retried later
  starts it again only if the pipeline then ends another way.
- A skipped pipeline, and Forgust's own, start nothing. One that waits for a
  manual job hasn't ended.
- Workflows can follow each other, three in a row at most after the first; one
  can't name itself.
- It starts only if that person may still run pipelines on the branch or tag (for
  a merge request, push to the project).
- With a `concurrency` group (its own or a job's), it doesn't start for a commit
  when it already did for a newer one of the same branch: a slow test of an
  older commit doesn't undo the newer one's deployment.
- On a merge train, a failure is followed once the merge request has left the
  train, and a canceled pipeline by nothing: a train that changes cancels its
  own.
- If the server can't start them, after trying for a while, the first pipeline
  fails and says so; retrying it starts them again.
- It counts for "the pipeline must succeed" and merge trains, as the commit's
  other workflows: a merge request isn't ready between the end of the first and
  the start of those that follow.

### Jobs

| Key | |
|---|---|
| `name` | Shown in the pipeline; the job's id by default. |
| `needs` | Jobs that must end first: ids, or `{ job, artifacts: false }` not to download its artifacts, or `{ job, optional: true }` to run without it when it isn't planned (its `if:` was false). |
| `paths`, `paths-ignore` | The job is planned only when the push or merge request changed a file they let through, with the patterns of `on.push.paths` (GitLab's `rules:changes`). A job skipped this way skips the jobs that need it, unless that need is optional. When the changes aren't known (a branch's first push, a tag, a schedule, a manual run), it runs. |
| `exists` | The job is planned only when the commit has a file that matches: a path from the repository's root (`Dockerfile`), or a list of paths and patterns as `on.push.paths` takes them (`docker/**`; `!` leaves some out). It looks at the commit's files, whatever the event and whatever changed; a folder is no file (`docker/**`). A job left out this way skips the jobs that need it, unless that need is optional. With `if` or `paths`, all must let the job through. |
| `if` | A condition, evaluated when the pipeline is created; false leaves the job out. |
| `when` | `on_success` (default), `on_failure`, `always`, `manual`, or `delayed` with `start-in: 30m`. When a job fails (and isn't allowed to) or is canceled, the jobs that need it are skipped, then those that need them, to the end of the chain. `on_failure` runs when a job it `needs` itself failed or was canceled, not one skipped before it; when none did, it is skipped and the jobs that need it still run. `always` runs however they ended. |
| `manual-confirmation` | What a manual job asks before it runs (`when: manual`). |
| `allow-failure` | `true`, or `{ exit-codes: [4, 137] }`. |
| `timeout` / `timeout-minutes` | `timeout: 1h 30m` (or `90s`, `2 days`), or a number of minutes. |
| `retry` | A number up to 2, or `{ max, when, exit-codes }` with `when` from `always`, `script_failure`, `runner_system_failure`, `job_execution_timeout`, `image_pull_failure`, `service_unhealthy`, `runner_interrupted`, `unknown_failure`, and `exit-codes: [137]`: the exit codes of a failed script that are retried. |
| `matrix` | Axes of values; one job per combination, with `include` and `exclude`. Each gets `CI_NODE_INDEX` (from 1) and `CI_NODE_TOTAL`, as GitLab's `parallel:` jobs do. With `fail-fast: true` beside the axes, a job of the matrix that fails (its retries used up, and the failure not allowed by `allow-failure`) cancels the others that have not ended, but manual ones nobody started. Off by default, unlike GitHub. |
| `runs-on` | Runner tags: the job goes to a runner that has them all. A label the instance maps to an image (`ci.runs_on_images`, e.g. `ubuntu-latest`) is no tag: it gives the image of a job that sets none. |
| `image` | `rust:1.92`, or `{ name, entrypoint, pull-policy, platform }` ([Images](#images)). Here or in `defaults`, unless a `runs-on` label stands for one. Without one, a job with `runs-on:` tags runs on a host runner's shell ([Runners](#runners)), and can't have `services`; without tags either, it's an error. |
| `services` | Containers next to the job, keyed by host name: an image, or `{ image, env, command, entrypoint, ports, health, options }`, whose `image` takes the same fields as a job's. |
| `env` | The job's variables. |
| `checkout` | `true` (default), `false`, or `{ depth: N, lfs: true, submodules: true }` (`depth: 0`: the whole history; `lfs`: the Git LFS files too, with git-lfs in the image; `submodules`: `true`, or `recursive` for theirs too; those on this instance with the job's token). |
| `steps` | What the job runs, in order (at most 256). |
| `after` | Steps run after `steps` whatever happened, even when the job failed or was canceled; `if: success()`, `failure()` or `always()` picks the job's outcome a step is for. |
| `artifacts` | Files to keep: `{ paths, exclude, when, expire-in, reports }`. |
| `cache` | Files kept between pipelines: one `{ key, paths, exclude, policy, when }`, or a list of up to 4. |
| `outputs` | Values the jobs that need it read as `needs.<job>.outputs.NAME` (below). |
| `environment` | Where it deploys: a name, or GitLab's fields `{ name, url, action, on-stop, auto-stop-in, deployment-tier }` (`action`: `start` by default, `prepare`, `stop`, `verify`, `access`; `on-stop`: the job that stops it). Its deployment follows the job, protected environments apply, and the job gets the `CI_ENVIRONMENT_*` variables. |
| `id-tokens` | OIDC tokens for a cloud provider or Vault, GitLab's way: `{ NAME: { aud } }`, each a masked variable holding a JWT the instance signs, its claims naming the project, the ref and the environment. |
| `secrets` | Secrets the job reads from the secret storage when it starts: `{ NAME: { path, field, role } }`, each a masked variable (below). |
| `pages` | `true`, or `{ publish: dir }` (`public` by default): once the job passed on the default branch, that folder of its artifacts is the project's site (the folder is added to `artifacts.paths`). |
| `release` | GitLab's fields `{ tag-name, tag-message, name, description, ref, released-at, assets: { links: [{ name, url, filepath, link-type }] } }`, decided when the pipeline is created: the release is made, as the job's user, once the job passed. |
| `concurrency` | A group's name, or `{ group, cancel-in-progress }`: one job of the group runs at a time in the project, the others wait their turn (GitLab's resource groups). With `cancel-in-progress: true`, a job that is ready to run cancels the group's jobs of older pipelines, running or waiting their turn, and is the next to start once they have stopped. It never cancels a job of its own pipeline or of a newer one, an environment's stop job, a merge train's job, or one its user may not cancel (a protected branch's): it waits for those. A group whose name comes out empty is an error. |
| `coverage` | GitLab's `'/regex/'`: the job's coverage, from the last line of its log that matches (the last group when it has groups). |

`secrets:` needs an instance with a secret storage, OpenBao or HashiCorp Vault (`[secret_storage]`), or the
pipeline fails when it is created:

```yaml
    secrets:
      DB_PASSWORD: { path: secret/my-app/db, field: password }
      API_KEY: { path: secret/shared/api, field: key, role: deploy }
```

`path` is the KV mount and the path in it, as `bao kv get` takes them, and
`field` one of its fields; both are written as they are, without `${{ }}`.
`role` is the role of the secret storage's JWT auth the job signs in with; without one,
the instance's (`secret_storage.ci_role`). The server reads the secrets as it hands
out the job, signed in with an ID token of that job's: the role's
`bound_claims` (`project_path`, `ref`, `ref_protected`, `environment`…) decide
what it may read, and runners need no access to the secret storage. Bind `ref_protected`
for what only protected branches and tags may read: `ref` alone says a branch's name, and a
merge request's pipeline has its source's. A merge train's pipeline tests a merge, not a
branch: its `ref_type` is `merge_train` and its `ref` is `refs/merge-requests/<iid>/train`.
When one can't be
read, the job fails and its log says why. A job reads at most 50. They win over
CI variables of the same name. A CI variable can also be a reference to
the secret storage, set in the project's or the group's settings: it is read the same way,
with the instance's role, so `vars.NAME` has no value when the pipeline is
created and is an error.

`path` can also be one where the secret storage makes credentials when it is read
(`database/creds/my-app`, a cloud's): the job gets an account of its own, all
the fields it names from the same one. The server renews it while the job runs
and has the secret storage revoke it once the job ended.

A service with `health: { cmd, interval, timeout, retries, start-period }`
must report healthy before the first step; the job fails if it doesn't.
While it starts, the runner checks it more often than its `interval`
(100 ms after the first check, then less and less often), so the steps
start as soon as it's ready; `retries` still counts one failure an
interval.

#### Images

```yaml
    image: { name: "alpine:3", platform: linux/arm64, pull-policy: always }
```

- `pull-policy`: `always` asks the registry before the job, `if-not-present`
  pulls only an image the runner doesn't have, `never` pulls nothing and fails
  without it. By default, the runner's own (`[docker] pull_policy`). A job
  chooses on a runner set to `if-not-present` (the default); one set to
  `always` or `never` keeps to it, and a job that asks for another fails.
- `platform`: another build of the image than the runner's own: `linux/amd64`,
  `linux/arm64`, `linux/386`, `linux/arm/v7`, `linux/arm/v6`, `linux/riscv64`,
  `linux/ppc64le`, `linux/s390x`, `linux/loong64` or `linux/mips64le`; it takes
  `${{ matrix.platform }}`. The runner's machine must be able to run it, itself
  or through QEMU (`binfmt_misc`), which is slower: `runs-on:` tags choose a
  runner of that architecture instead. JavaScript actions can't run in an
  image of another architecture than the runner's.

A runner of an earlier release knows neither: a job that uses them fails there and says so.

### Artifacts and caches

```yaml
jobs:
  build:
    cache:
      key: { files: ["**/Cargo.lock"], prefix: cargo }   # or a plain key: deps
      paths: [target]
      fallback-keys: [cargo-]   # else the newest cache whose key starts so
    steps: [{ run: cargo build --release }]
    artifacts:
      paths: [target/release/app]
      expire-in: 1 week
      reports: { junit: "reports/*.xml" }
  deploy:
    needs: [build]        # gets target/release/app before its steps
    steps: [{ run: ./target/release/app --deploy }]
```

- **Artifacts** are packed after the job's steps (`when`: `on_success`
  by default, `on_failure`, `always`) and unpacked, in the workspace, into
  every job that `needs` the job. Paths are relative to the workspace, with
  `*`, `?` and `**`; a directory takes everything under it. `reports` take
  `junit`, `coverage`, `dotenv` and `scip` files (a SCIP index, for exact
  code navigation), and security findings (GitLab's JSON or SARIF) as
  `sast`, `dependency-scanning`, `container-scanning` and `secret-detection`;
  report files are kept apart from
  `paths`, and don't have to be in it. A `dotenv` report's variables
  (`KEY=value` lines) go to the jobs that need the job and take its
  artifacts, over their own `env:`.
- **Caches** are restored after checkout and saved after `after:` steps
  (`policy`: `pull-push` by default, `pull`, `push`). A `files:` key (up to
  32 paths or patterns: `**/Cargo.lock`, `!` to leave some out; at most
  1,000 matching files) changes whenever those files change in the commit.
  When the key has no cache yet, `fallback-keys` (up to 10, tried in order)
  restore the newest cache whose key starts with one of them. A cache
  is kept on the runner's host and, unless the runner says otherwise, on
  the server too, so every runner starts warm. Pipelines of protected
  branches and tags never share caches with the others. A cache that can't
  be restored or saved is a warning, never a failure. One found under its
  own key whose files the job left as they were isn't packed again: there is
  nothing new to save.

### Steps

| Key | |
|---|---|
| `run` | A script. |
| `shell` | `sh` (default), `bash`, `pwsh`, `python`, or a command with `{0}` for the script file, e.g. `bash -eo pipefail {0}`. |
| `id`, `name` | The step's id and its title in the log. |
| `if` | A condition: decided when the pipeline is created, or by the runner when it reads `steps`, `env`, `secrets`, `job`, `runner` or a status function. Without a status function, the step also needs every earlier step to have succeeded. |
| `env` | Variables for this step. |
| `working-directory` | Relative to the checkout. |
| `timeout` / `timeout-minutes` | |
| `continue-on-error` | `true`: a failure doesn't fail the job. |

A step can instead call a function or an action: `uses:` with `with:` for
its inputs (and `id`, `name`, `if`, `env`, `timeout`, `continue-on-error`
as above).

```yaml
steps:
  - uses: actions/checkout@v4                     # the runner's own checkout
  - id: lint
    uses: registry.example.com/functions/ruff:1   # a function: func.yml at the image's root
    with: { args: check --output-format=github }
  - uses: astral-sh/setup-uv@v6                   # a GitHub action, from the instance's source
  - uses: ./ci/notify                             # func.yml or action.yml in this folder of the checkout
    with: { message: "lint said ${{ steps.lint.outputs.summary }}" }
```

### Functions

A function is a folder with a `func.yml`, in GitLab's format: a `spec:`
with typed `inputs` (`string`, `number`, `boolean`, `array`, `struct`,
with `default`s) and `outputs` (or `outputs: delegate`), then `exec:` (one
`command`, its `work_dir`) or `run:` (steps of their own: `name`, `script`
or `func`, `inputs`, `env`, and `delegate:` to take one step's outputs).

| `uses:` | |
|---|---|
| `./path` | A folder of the checkout with a `func.yml`, or a definition file (`./ci/dry-run.yml`), read when the step runs. |
| `host/path:tag` or `host/path@sha256:…` | An image: its layers are the function's files, `func.yml` at the root. `host/path:tag sub/func.yml` takes another definition of the image. |

An image is pinned to its digest when the pipeline is created: retrying a
job runs the same function, and the job page lists each one with its
digest. Images of Forgust's registry are read with the rights of who made
the pipeline; another registry is read with the credentials of
`DOCKER_AUTH_CONFIG`. A function a function calls by tag is pinned by the
runner when the job reaches it, and listed too. An administrator can allow
only some registries (`ci.action_sources`); a reference from elsewhere
fails the pipeline. A job pulls at most 32 functions from registries,
those its functions call included. A registry on an internal address is refused
(`ci.action_sources_allow_local` allows it).

The runner keeps the images it pulled (`[cache] dir`); the files are
read-only for the steps. Inside `func.yml`, `${{ … }}` reads `inputs` (`inputs.cfg.level`
in a struct), `steps.<name>.outputs`, `env`, `vars` (the job's variables)
and `func_dir`, `work_dir`, `output_file`, `export_file`; outputs and exports
are written as JSON lines, `{"name": "x", "value": …}`, and exports become
variables of the steps after. A struct or array used inside text is written
as JSON. This is the expression language above, not GitLab's: its other
functions and operators aren't there.

Git references of functions and `builtin://` functions are refused with
a message.

### Actions

A GitHub-style action is a folder of a git repository with an
`action.yml`. Composite actions (`runs.using: composite`), JavaScript
actions (`runs.using: node24`, `node20`…) and Docker actions
(`runs.using: docker`, or an image itself: `uses: docker://…`) run.

**JavaScript actions** run on the runner's Node 24, whatever `nodeNN` they
were written for, as on GitHub's runners (one for a newer Node is refused).
It isn't the job's own Node: a job that builds with another takes it from its
`image:` or from `actions/setup-node`.
- The job's image needs a C library: glibc 2.28 or later with `libstdc++`
  (Debian, Ubuntu, Fedora, UBI, distroless/cc), or musl (Alpine, bare or not).
  `scratch`, distroless/static and busybox images can't run them.
- `main` runs as the steps' user, in the workspace, with `INPUT_<NAME>`, the
  `GITHUB_*` variables and files, and workflow commands (`::add-mask::`…).
  Its outputs are what it writes to `$GITHUB_OUTPUT`.
- `pre` runs before the job's first step, for actions from a repository (a
  local `./` action has no checkout yet); `post` runs after the job's steps,
  the last action first, before caches are saved and artifacts uploaded. Each
  when its `pre-if` / `post-if` holds, `always()` by default. What a phase
  writes to `$GITHUB_STATE` the later ones read as `STATE_<NAME>`. A `post`
  runs with the job's environment as it is then (what `main` exported
  included) and its step's whole timeout. A failing `pre` fails the job; a
  failing `post` too, unless its step continues on error, once the caches
  and artifacts are saved.
- An input the action doesn't declare is passed on all the same, after a
  warning, as on GitHub.
- `setup-*` actions install their tools under `$RUNNER_TOOL_CACHE`, a folder
  of the job.
- Actions that use GitHub's cache service through its toolkit
  (`setup-node`'s or `setup-python`'s `cache:`, `setup-go`'s caching) skip
  it with a warning: use `actions/cache` or `cache:`.
- Forgust doesn't have GitHub's API, REST or GraphQL: an action that calls
  it here gets a 501 that says so, which most show as their error. That is
  at `$GITHUB_API_URL` (`/api/v3`, as on GitHub Enterprise); Forgust's own API
  is at `$GITHUB_SERVER_URL/api/v1`. One call
  is answered, `GET /repos/{owner}/{repo}`, for actions that start by reading
  the repository: without a token for a public project, else with the job's.

**Docker actions** run in a container of their own beside the job's, on the
job's network (its services answer by alias), with its CPU and memory
limits. They need the runner's Docker executor (Docker or rootless Podman).
- The image: an `action.yml`'s `image: docker://…`, pulled as written; its
  `image: Dockerfile` (a path in the action), built by the runner, without
  what the Dockerfile's folder's `.dockerignore` leaves out, as `docker
  build` does. A repository's action is built from the runner's own copy of
  its commit, once, and the image kept for the runner's later jobs while it
  keeps that commit (`[cache]`); a local `./` action is built from the
  checkout, once per job. A Dockerfile behind a link is refused.
- A build's output is in the step's log, masked. It has the job's CPU and
  memory limits, the step's timeout and cancel stop it, and it reuses no
  layer of an earlier build. A local action's is built on the job's
  network; a repository's, kept for other jobs, isn't.
- `uses: docker://image` is an action too: its `with.entrypoint` replaces
  the image's entrypoint, `with.args` is split into arguments as on GitHub
  (spaces, and double quotes around one with spaces), its other inputs are
  `INPUT_<NAME>`. In a workflow, it is pinned to its digest when the
  pipeline is created, as functions are; inside a composite action, when
  the job reaches it, and listed on the job page. `ci.action_sources`
  applies to both, not to an `action.yml`'s own `image:`; an image is
  matched by its whole name (`alpine:3` is `docker.io/library/alpine:3`).
- GitHub's paths: the workspace is `/github/workspace` (the working
  directory, `$GITHUB_WORKSPACE`), `$HOME` is `/github/home` (kept from one
  Docker action of the job to the next), the event is
  `/github/workflow/event.json`, and the step files and file variables are
  under `/github`. Paths in the job's variables that the container has too
  are given as it sees them; `PATH` is the image's own.
- The container runs as its image's user (root unless it sets `USER`), as
  on GitHub: what it writes in the workspace is that user's.
- `args` (one argument each) and `env` read `${{ inputs.* }}`; outputs are
  what it writes to `$GITHUB_OUTPUT`; its output is masked and its workflow
  commands read, as a script's.
- `pre-entrypoint` and `post-entrypoint` run in a container of the same
  image, with the same `args`, as a JavaScript action's `pre` and `post`.
- There is no Docker socket in the container (GitHub mounts
  `/var/run/docker.sock`): an action that runs `docker` itself fails.

| `uses:` | |
|---|---|
| `owner/repo@ref`, `owner/repo/path@ref` | From the instance's default source, `ci.actions_default`: github.com unless the administrator chose a group of this instance (`self:<group>`, e.g. mirrors), or no default at all (then write a full URL). It is one place, never a search: a repository of the same name elsewhere is never used instead. |
| `https://host/group/repo@ref` | Exactly that repository, on any forge. When the action is in a folder, put it after `//`: `https://host/group/repo//path/to/action@v1` (forges nest groups: only you know where the repository ends). |
| `./path` | A folder of the checkout with an `action.yml`. |
| `docker://image[:tag\|@sha256:…]` | A Docker action: that image, run beside the job. |

The version is pinned to its commit when the pipeline is created, so a
retry runs the same action; a commit (`@` and 40 hex) is used as is. The
server fetches the repository once and the runners download it from the
server; the job page lists each action with its commit. An action an
action uses is pinned when the job reaches it, and listed too.
`ci.action_sources` applies to actions as to functions.

An action that isn't from the checkout (`./path`) doesn't read the job's
token by itself, unlike on GitHub: in it, `github.token` is empty, an
input's default included, since an action written for github.com would send
it there. The log says so when an input is left empty. One that calls this
Forgust is given it: `with: { token: "${{ github.token }}" }`; for
github.com, give it a token made there. `actions/github-script`, which
refuses an empty token, gets the word `not-given` for one: its script runs,
and a call it makes with it is refused.

These actions are the runner's own steps, whatever the source; an input
the table doesn't name is refused, never ignored:

| Action | Becomes | Inputs |
|---|---|---|
| `actions/checkout` | The job's checkout, at that place (the job then has no other). | `fetch-depth` (1 by default, `0`: the whole history), `lfs`, `submodules` (`true` or `recursive`); `persist-credentials`, `clean`, `show-progress`, `set-safe-directory` change nothing. |
| `actions/cache`, `actions/cache/restore`, `actions/cache/save` | A cache restored there and, for `actions/cache`, saved after the job's steps when they succeeded, unless it was found under its own key: that save step is then skipped (as on GitHub; a fallback's doesn't count). `actions/cache/save` always saves, as does `cache:`, unless the files are still as they were restored under that key. | `key`: text, values known when the pipeline is created, `runner.os`, and at its end one `hashFiles(…)` of up to 32 workspace paths or patterns (`**/Cargo.lock`, `!` to leave some out); `restore-keys`: one start of an older key a line, as `key` but without `hashFiles`; `path`: workspace paths, `!` to leave one out. Outputs `cache-hit` (the key itself was there) and `cache-matched-key`. |
| `actions/upload-artifact` | The paths join the job's artifacts, uploaded when the job ends: a job's uploads share one `if:` (`success()`, `failure()`, `always()`). | `name` (`artifact` by default), `path`, `retention-days`; `compression-level` changes nothing. |
| `actions/download-artifact` | The artifacts of the jobs it `needs`: those that uploaded `name`, or all. They are unpacked where they were, in the workspace. | `name`, `path` (`.` only). |

#### What works

Widely used actions of the GitHub marketplace, each run from github.com on
2026-12-25 with `runs-on: ubuntu-latest` (`buildpack-deps:noble`), and those of
`docker/` that run `docker` in `docker:29-cli`:

| Action | | |
|---|---|---|
| `actions/checkout`, `cache`, `upload-artifact`, `download-artifact` | Works | The runner's own steps, with the inputs above. |
| `actions/setup-node@v7`, `setup-python@v7`, `setup-java@v6`, `setup-go@v7` | Works | Their own caching is skipped with a warning. |
| `astral-sh/setup-uv@v7`, `ruby/setup-ruby@v1` | Works | |
| `pnpm/action-setup@v6` | Works | After `actions/setup-node`: it runs the job's `npm`. |
| `hashicorp/setup-terraform@v4` | Works | With `terraform_wrapper: false`, or after `actions/setup-node`: its wrapper runs on the job's Node. |
| `dtolnay/rust-toolchain@stable` | Works | |
| `Swatinem/rust-cache@v2` | Does nothing | It needs GitHub's cache service, and ends without a word: use `actions/cache`. |
| `golangci/golangci-lint-action@v9` | Works | After `actions/setup-go`; its cache is skipped with a warning. |
| `dorny/paths-filter@v4` | Works on a push | On a merge request it asks GitHub's API if it is given a `token`: leave it out. |
| `docker/login-action@v4` | Works | In an image with the `docker` command. |
| `peaceiris/actions-gh-pages@v4` | Works | It pushes a branch, which the job's token can't: give it a token with `write_repository` as `personal_token`. |
| `aws-actions/configure-aws-credentials@v6` | Reaches AWS | Tried with keys AWS refuses, not with real ones. |
| `actions/github-script@v9` | In part | A script that doesn't call `github.*` works. |
| `docker/setup-qemu-action@v4`, `setup-buildx-action@v4`, `build-push-action@v7` | No | They need a Docker engine, and a job has none. |
| `docker/metadata-action@v6` | Works | For a private project, or one in a subgroup, with `github-token: "${{ github.token }}"`. |
| `codecov/codecov-action@v7` | Works | Tried with `dry_run`, without an upload. |
| `softprops/action-gh-release@v3`, `peter-evans/create-pull-request@v8`, `actions/stale@v11` | No | GitHub's API. `create-pull-request` pushes its branch first, when its `token` may. |
| `actions/labeler@v7` | No | GitHub's API; it takes the refusal for a missing pull request, and ends well having done nothing. |

### Expressions

`${{ … }}` in names, `if:`, `image`, `env`, cache keys and scripts is evaluated when the
pipeline is created, from `github` (`ref`, `ref_name`, `ref_type`, `sha`,
`event_name`, `repository`, `repository_owner`, `server_url`, `actor`,
`base_ref`, `head_ref`), `vars`, `inputs` and `matrix`, with the operators
`== != < <= > >= && || !` and the functions `contains`, `startsWith`,
`endsWith`, `format`, `join` (of a string: there are no arrays yet), and
`matches(text, 'regex')`: GitLab's `=~`, a search with RE2's syntax
(flags inline: `(?i)^release/`), for these only, not while the job runs.
`hashFiles(…)` ends an `actions/cache` key (a `cache:` key takes `files:`);
`toJSON`, `fromJSON` and `hash` are refused as not supported yet.

Some expressions are evaluated by the runner, while the job runs, in a
step's `run`, `env` and `if:`, and in the workflow's and job's `env`
(without `steps`: those are evaluated once, before the first step). One
expression can't mix them with the ones above.

| | |
|---|---|
| `steps.<id>.outputs.NAME` | What an earlier step wrote to its output file. The step needs an `id:`. |
| `steps.<id>.outcome`, `.conclusion` | `success`, `failure`, `cancelled` or `skipped`; the conclusion of a failure allowed by `continue-on-error` is `success`. |
| `env.NAME` | The job's variables, with those earlier steps added. |
| `secrets.NAME` | A masked CI variable, or one of the job's `secrets:`; `secrets.GITHUB_TOKEN` is the job token. |
| `job.status` | `success`, `failure` or `cancelled`. |
| `runner.os`, `runner.arch`, `runner.temp`, `runner.tool_cache` | `Linux`; `X64` or `ARM64`; a temporary directory; where `setup-*` actions install. |
| `runner.debug` | Empty: there is no debug logging to turn on. |
| `needs.<job>.outputs.NAME` | An output of a job this one needs (its `outputs:`). |
| `needs.<job>.result` | How that job ended: `success`, `failure`, `cancelled` or `skipped`; a matrix's jobs as one. |
| `success()`, `failure()`, `always()`, `cancelled()` | In `if:`. |

They're checked when the pipeline is created (a `steps.<id>` must be an
earlier step of the job), and their values never leave the job: a secret
stays `[MASKED]` in the log.

A job passes values on with `outputs:`, evaluated once its steps ended;
the jobs that list it in `needs` read them. An output holding a masked
value is left out, as on GitHub. A matrix's jobs give one set of outputs
(the last one's value of each).

```yaml
jobs:
  build:
    outputs: { version: "${{ steps.v.outputs.version }}" }
    steps:
      - id: v
        run: echo "version=$(cat VERSION)" >> "$FORGUST_OUTPUT"
  deploy:
    needs: [build]
    steps:
      - run: ./deploy ${{ needs.build.outputs.version }}
```

### Step files and workflow commands

A `run:` step passes values on through files, as on GitHub (`GITHUB_OUTPUT`,
`GITHUB_ENV` and `GITHUB_PATH` name the same files):

- `$FORGUST_OUTPUT`: `NAME=value` lines, or `NAME<<EOF` … `EOF`, become
  `steps.<id>.outputs.NAME`;
- `$FORGUST_ENV`: the same lines become variables of the next steps;
- `$FORGUST_PATH`: one directory per line, put first in the next steps' `PATH`.

Up to 1 MiB is read from each. Lines a step prints are read as commands:
`::add-mask::VALUE` masks a value for the rest of the job,
`::group::TITLE` … `::endgroup::` fold lines into a collapsed section,
`::error::`, `::warning::` and `::notice::` (with `file=`, `line=`,
`col=`, `title=`) stand out, `::debug::` is dropped, and
`::stop-commands::TOKEN` … `::TOKEN::` prints lines as they are.

```yaml
steps:
  - id: version
    run: echo "value=$(cat VERSION)" >> "$FORGUST_OUTPUT"
  - run: ./release.sh "${{ steps.version.outputs.value }}"
    if: steps.version.outputs.value != ''
    env: { TOKEN: "${{ secrets.RELEASE_TOKEN }}" }
```

### Variables

Every job gets GitLab's predefined CI variables, which tools inside jobs
read (`CI_COMMIT_SHA`, `CI_JOB_TOKEN`, …, without `CI_JOB_STAGE`), then the
workflow's and the job's `env`, then the project's CI variables, then the
pipeline's; a step's `env` comes last and wins. Masked variables read `[MASKED]` in the log. A file
variable is written to a file only the steps' user can read, and the
variable holds that file's path.

`GITHUB_TOKEN` is not set as a variable, as on GitHub: a step that needs it
says so, with `env: { GITHUB_TOKEN: "${{ secrets.GITHUB_TOKEN }}" }`. It is
this Forgust's job token, not one of github.com: tools such as `gh` send it
to github.com, which must not have it and refuses it. For github.com, save a
token made there as a masked CI variable (`GH_PAT`) and pass that one.
