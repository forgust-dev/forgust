# forgust-runner

Forgust's own CI runner. It runs the pipelines of `.forgust/workflows/`
(the format: [forgust-workflows](../forgust-workflows/README.md)) and
Forgust's own (built-in Renovate, security scanning, SBOMs, AI review), on
instance runners.

One connection per runner (a WebSocket the runner opens, so it needs no
inbound port). Jobs with an image run in Docker or rootless Podman, with the
step agent (`forgust-runner-agent`) inside each job's container; jobs
without one on this host's shell ([Shell executor](#shell-executor)), with
the same agent. A runner may have both.

## Install

"Add a runner" (Admin > Runners, or a group's or project's CI/CD settings)
gives the command to paste on the runner's machine. There are two kinds:

- **its jobs run in containers**, on a machine with Docker: below;
- **its jobs run on the machine itself**, without Docker:
  [Install on a host](#install-on-a-host).

The image ships both binaries, static:

```sh
# 1. register: makes the runner's key and writes its config into the volume
docker run --rm -v forgust-runner:/etc/forgust-runner ghcr.io/forgust-dev/forgust-runner \
  register --url https://git.example.com --token fgrt-…

# 2. run: jobs go to the engine whose socket is mounted
docker run -d --name forgust-runner --restart unless-stopped --stop-timeout 3600 \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v forgust-runner:/etc/forgust-runner ghcr.io/forgust-dev/forgust-runner
```

The token is in that command. It's spent at registration: from then on the
runner proves itself with its key.

The URL is the one Forgust shows with the token ([Encryption](#encryption)).

The runner itself can be outside a container, its jobs still in some: unpack
[a release's archive](#install-on-a-host) in `/usr/local`, then run
`forgust-runner register …` and `forgust-runner run`. The archive has the
Node of JavaScript actions for glibc images only: for Alpine ones too, copy
the image's `/usr/local/lib/forgust-runner/node` over it, or set `node_dir`.

### Stopping

The first SIGTERM or SIGINT drains the runner: it takes no more jobs, lets
the running ones finish, reports them, and exits. A second one cancels them,
waits for their cleanup and exits. `docker stop` kills a container 10 s after
SIGTERM unless told otherwise, hence `--stop-timeout` above (an hour, the
default job timeout); under systemd, set `TimeoutStopSec` the same way
([`install`](#install-on-a-host) does).

**Mounting the engine's socket gives root on that host.** Run the runner on
a machine meant for CI, or use rootless Podman.

### Rootless Podman

Start the user's socket and point the runner at it:

```sh
systemctl --user enable --now podman.socket
FORGUST_RUNNER_DOCKER__HOST=unix://$XDG_RUNTIME_DIR/podman/podman.sock forgust-runner run
```

## Configuration

`/etc/forgust-runner/config.toml` (`--config` to change it). Any key can be
overridden as `FORGUST_RUNNER_<KEY>`, with `__` between levels, e.g.
`FORGUST_RUNNER_DOCKER__SLOTS=8`.

```toml
url = "https://git.example.com"   # written by register
runner_id = 12                     # written by register
key_file = "runner.key"            # next to the config
# ca_file = "server-ca.pem"        # Forgust's own authority, trusted alone (written by register and trust)
name = "ci-1"
# node_dir = "/usr/local/lib/forgust-runner/node"   # JavaScript actions' Node; else ../lib/forgust-runner/node next to forgust-runner

[docker]
slots = 4                   # jobs at once; 0 turns the executor off
# host = "unix:///run/user/1000/podman/podman.sock"   # else DOCKER_HOST, else the local socket
# agent = "/usr/local/bin/forgust-runner-agent"       # else next to forgust-runner
pull_policy = "if-not-present"   # or "always", "never"; jobs may choose their own only with "if-not-present"
# network_mode = "host"     # instead of the runner's networks; services are then on localhost
# cpus = "2"                # per job container
# memory_mb = 4096          # per job container
# warm_idle_secs = 600      # containers started ahead for images used this recently; 0 turns that off
# git_image = "ghcr.io/forgust-dev/forgust-runner:0.17.0"   # checkouts in images without git; else the runner's own image at its version

[shell]                     # jobs without an image, on this host; off by default
# slots = 2                 # jobs at once; 0 (the default) turns it off
# user = "forgust-ci"       # who runs the steps: not root, not the runner's user (required with slots)
# dir = "builds"            # jobs' directories, next to the config
# agent = "/usr/local/bin/forgust-runner-agent"       # else next to forgust-runner

[microvm]                   # jobs with an image, each in a virtual machine; off by default (experimental)
# slots = 2                 # jobs at once; 0 (the default) turns it off; needs [docker] slots = 0
# cpus = 2                  # of each VM
# memory_mb = 4096          # of each VM
# disk_gb = 20              # the most a job may write
# bin_dir = "/usr/local/lib/forgust-runner-microvm"   # cloud-hypervisor, pasta, vmlinux
# dir = "microvm"           # the images' disks and the jobs', next to the config
# builder_image = "docker.io/moby/buildkit:v0.35.2@sha256:…"   # builds Docker actions' Dockerfiles
# git_image = "ghcr.io/forgust-dev/forgust-runner:0.17.0"   # as [docker]'s
# agent = "/usr/local/bin/forgust-runner-agent"       # static; else next to forgust-runner

[cache]                     # jobs' `cache:`; these are the defaults
# dir = "cache"             # next to the config
# max_size_mb = 20480       # with functions and actions; past this, the least recently used go
# max_age_days = 14         # unused this long, they go
# shared = true             # also keep them on the server (sent after the job's result), when another runner could take the project's jobs

[git]                       # the projects' mirrors, in [cache] dir's .mirrors; these are the defaults
# mirror_max_size_mb = 10240   # past this, the least recently used go; 0 turns them off
# mirror_max_age_days = 14     # unused this long, a mirror goes
```

Jobs without services share one network per runner, made with traffic
between its containers turned off: they reach the outside, not each other.
A job with services gets a network of its own, where they answer to their
names. On Podman, which can't turn that traffic off, every job gets its own.

## Run a job here

`forgust-runner exec` runs one job of a workflow on your machine, in Docker,
as a runner would: to try a workflow before pushing it. It needs the two
binaries (a release's archive, [above](#install-on-a-host)), `git` and an
engine (`DOCKER_HOST`, else the local socket); no server, no registration.

```sh
forgust-runner exec .forgust/workflows/ci.yml --job test
forgust-runner exec .forgust/workflows/ci.yml --job "build (x86_64)"   # one of a matrix
DEPLOY_KEY=… forgust-runner exec .forgust/workflows/release.yml \
  --event manual --input level=patch --var REGION=eu --secret DEPLOY_KEY
```

The job gets the working tree as it is, what isn't committed too, but not
what git ignores. It works on a copy in its container: your files, index
and commits don't change. The command leaves with the exit code of the
script that failed; Ctrl-C cancels the job and removes its containers.

| Option | |
|---|---|
| `--job` | The job's key, or its name. Not needed when only one job runs. |
| `--event` | `push` (the default, of the current branch), `merge-request` (into `--target`, `main` by default) or `manual`. The workflow's `on:` isn't checked; `if:` and `exists:` are. |
| `--input NAME=VALUE` | An input of a manual run. |
| `--var NAME=VALUE` | A CI/CD variable: the project's aren't known here. |
| `--secret NAME` | A masked one, its value read from your environment. Also for what the job's `secrets:` and `id-tokens:` give it. |
| `--image` | Another image than the job's; needed for a job without one. |
| `--agent` | The step agent, when it isn't next to `forgust-runner`. |
| `--cache-dir` | Where caches stay between runs, in a `forgust-runner-exec` folder of their own; `~/.cache` by default. One `exec` at a time uses it. |

What needs a server differs, and the command says so:

- actions of git repositories (`uses: owner/repo@ref`) can't run; functions,
  local actions and `docker://` images from public registries do;
- the jobs it `needs` don't run: they count as passed, without outputs, and
  their artifacts aren't there; the job's own artifacts and reports aren't kept;
- there is no job token: private images must be on the machine already
  (`docker pull`), and submodules must be public.

## Its page

With each heartbeat the runner says how its machine is, for its page in
Forgust: its CPUs and memory and how much of them is used (by whatever runs
there), how full the disks with its jobs' files and its caches are, and what
those caches are, by kind and for the ten projects that take the most. An
engine reached over TCP (`host = "tcp://..."`), which may be on another
machine, only says its CPUs and memory. Who may use the runner without managing it doesn't see which projects
it keeps caches for.

## Encryption

A runner never talks to Forgust in clear, unless Forgust is on the same
machine (loopback): it refuses to, and so does Forgust. Two ways:

- **Forgust's URL is https** (a reverse proxy serves it): the runner uses it,
  and checks its certificate with the system's authorities. The proxy decides
  the key exchange: the runner offers X25519MLKEM768 (post-quantum) first.
- **It is not**: the runner uses Forgust's own TLS, on the port Forgust
  already has: it answers both http and https there, so there is nothing to
  open or set up. Its certificate comes from an authority
  Forgust made for itself (`runner-ca.pem` in its data directory: back it up);
  the runner's token carries the authority's fingerprint. The runner trusts
  that authority alone (`server-ca.pem`, next to the config), and accepts
  nothing but TLS 1.3 with X25519MLKEM768, which is compiled in both: nothing
  is asked of the host. To
  use it although a proxy serves Forgust over https, set
  `server.runner_tls_url` to Forgust's own address, past the proxy, e.g.
  `https://10.0.0.5:8080`.

A runner in a container beside Forgust's reaches it by its service name: list
that URL in Forgust's `ci.runner_urls` (`["https://forgust:8080"]`) and register
with it, `--url https://forgust:8080`, and the token Forgust shows. When a proxy
serves Forgust over https, set it as `server.runner_tls_url` instead.

The runner proves who it is with an ML-DSA-65 key (post-quantum), made at
registration. One registered by 0.15 or older has an Ed25519 key: it moves by itself
the first time the new version connects, with nothing to do.

A runner already registered at a plain http URL moves with its key. The URL
and fingerprint are in the server's log at start (`TLS for runners`):

```sh
forgust-runner trust --url https://git.example.com:8080 --fingerprint 07d3…
```

One that came by a plain http entry of `ci.runner_urls` needs that entry changed to https first
(or `server.runner_tls_url` set, behind a proxy): Forgust refuses a URL it does not know.

Over Forgust's own TLS, with its URL plain http, jobs use it too: their
checkout, `CI_SERVER_URL`, `CI_API_V4_URL`, `CI_REPOSITORY_URL`. `git` in the
checked-out repository and Node trust its authority already; for the rest,
`CI_SERVER_TLS_CA_FILE` is its file: `curl --cacert "$CI_SERVER_TLS_CA_FILE" …`.
The key exchange is then what the image's `git` or `curl` has.

What this doesn't cover, while Forgust's URL is plain http: images the Docker
engine pulls from Forgust's registry or pushes there, the built-in Renovate,
and links and `${{ github.server_url }}` in workflows, which keep Forgust's
URL. An https URL covers them all.

## What a job gets

- **Images:** the job's image and its services' images, pulled by the policy
  above. Images in Forgust's own registry are pulled with the job's token.
  For another private registry, add a CI variable `DOCKER_AUTH_CONFIG` holding
  Docker's `config.json` (`{"auths": {"ghcr.io": {"auth": "<base64 of user:password>"}}}`),
  as with GitLab; the entry for the image's registry is used.
- **Network:** one per job. Services are reachable by their name in
  `services:`, after their `health:` check passes.
- **Workspace:** a volume at `/workspace`, the steps' working directory.
  Checkout uses the image's `git`. In an image without it, the runner runs
  the checkout in a container of `git_image` (its own image by default) on
  the job's workspace and network: submodules and LFS files too, but the
  steps still can't run git.
- **Git mirror:** the runner keeps a mirror of each project's repository it
  checks out, a bare repository in `[cache] dir`'s `.mirrors`, fetched into
  with the job's token and the host's `git` (the runner's image has it;
  without one there are no mirrors). Before a job's first checkout, it
  fetches what the mirror lacks at the checkout's depth (a project's first
  job, what its checkout would have), then copies the job's commit into
  the workspace, so the checkout fetches nothing; submodules and LFS files
  are still fetched by the job. A job is seeded only after the forge
  accepted its token. No job sees a mirror or can write to one. A fetch
  that stalls for a minute gives up, and the job fetches by itself. Past
  `mirror_max_size_mb`, the least recently used mirrors go, and so does a
  mirror unused for `mirror_max_age_days`.
- **Warm containers:** a job (not on Podman) may start in a container the
  runner made and started ahead for its image, its agent waiting on the
  network of the jobs without services (or on `network_mode`'s); for a job
  with a network of its own, it's moved there first. There are as many per
  image as its jobs ran at once in the last `warm_idle_secs`, at most
  `slots` in all, made after a job of the image ran and again as jobs take
  them. One serves a single job, and goes with it; one made of another
  build of the image's tag (`pull_policy = "always"`) is never used. They
  carry the `dev.forgust.warm` label and go when the runner stops, or when
  their image goes unused for `warm_idle_secs`.
- **Its end:** the result is reported at once, before its changed caches are
  saved: what becomes of them is in the runner's own log, and a job on this
  runner that restores one meanwhile waits for it. The slot takes another
  job as soon as the job's containers are gone, while its volumes are
  removed and its shared caches sent. At most `slots` more jobs than run are cleaned up
  after at once: past that, slots wait.
- **User:** steps run as the image's user, root or not, and that user owns
  the workspace.
- **Environment:** the job's variables are given to the steps only; they
  aren't in the job container's config, so `docker inspect` doesn't show
  them. A Docker action's container is the exception, as on GitHub: its
  variables are in its config while it runs, and it's removed when it ends.
  A file variable is written to a file only the steps' user can read, and
  the variable holds that file's path.
  Masked values and the job token are replaced by `[MASKED]` before the log
  leaves the container.
- **Artifacts and caches:** packed and unpacked inside the container as the
  steps' user; the runner sends them to the server over HTTP, straight to
  object storage when the server uses S3. Artifacts are a zip (big files that
  don't compress are stored in it as they are), caches a
  tar.zst kept in `[cache] dir`. Each transfer is timed on the job page; cache
  hits and sizes go to CI analytics, and the host's cache usage to its runner
  page.
- **Functions:** a `uses:` from a registry is pulled by the runner, by the
  digest the server pinned, with the same credentials as images (`ci.action_sources`
  of the server also bounds the functions they call). It is kept in
  `[cache] dir`'s `.functions`, sent to the agent, and read-only for the steps.
- **Actions:** a GitHub-style `uses:` (`owner/repo@ref` or a repository's
  URL) is pinned to a commit by the server, which fetches it; the runner
  downloads that commit from the server once and keeps it in `.actions`,
  for every later job. An action a composite action uses is pinned by the
  server when the job reaches it.
- **Node:** JavaScript actions run on the Node 24 the runner's image ships
  (its glibc and musl builds, about 260 MB). The Docker executor copies it
  once into a volume of its own, `forgust-node-<runner id>-<digest>`, named
  by what it holds, and mounts it read-only at `/forgust/node` in each job,
  never with the image's files at that path. A copy of other files (the
  runner was upgraded) goes when nothing uses it. When the copy can't be
  made, jobs run without it, saying so, and it's tried again ten minutes
  later: only JavaScript actions fail. Air-gapped hosts need nothing else.
- **Docker actions:** the agent asks, and the runner starts the action's
  container beside the job's: on its network, with its limits, the workspace
  at `/github/workspace` and a second volume of the job's at `/github`
  (`/forgust/github` in the job's container, where the agent keeps the
  action's step files; made only for a job with action steps). No Docker
  socket, no host path. Its output goes through the agent, which masks it,
  and so does a build's. A timeout or a cancel stops it, or its pull or
  build, and it never outlives its job.
  - A repository's action with a Dockerfile is built from the runner's copy
    of its commit (no link on the way), without BuildKit, on the runner's
    `network_mode` or the engine's default network (never a job's, whose
    services could answer its build), as `forgust-action-<runner id>:<commit>-…`,
    labelled `dev.forgust.action.runner`, and kept until that commit leaves
    `.actions`.
  - A local action's is built from the workspace, on the job's network,
    once per job, and removed with it.
  - Builds apply the context's `.dockerignore`, have the job's CPU and
    memory limits, reuse no layer of another build (`nocache`), and a
    failed one leaves no layer behind.
- **Cache size:** jobs' caches, functions and actions share `max_size_mb`
  and `max_age_days`: past the size, the least recently used go (a function
  or action used in the last 10 minutes stays, a job may be sending it).
  A job uses at most 32 functions and actions.
- **Cleanup:** everything the job created (containers, networks, volumes,
  local actions' images) is removed when it ends. All of it carries the
  `dev.forgust.runner` and `dev.forgust.job` labels, so what a crash left
  behind is removed when the runner starts again.

## Micro-VM executor

**Experimental.** Its files are a release's
`forgust-runner-microvm-<version>-linux-x86_64.tar.gz`, unpacked in `/usr/local`
(or [built](guest/README.md)). Each job with an image runs in a virtual
machine of its own (Cloud Hypervisor on KVM), with its own kernel, instead of
a container.

- **The host:** x86_64 Linux 6.8 or later, `/dev/kvm` and `/dev/net/tun` open
  to the runner's user (usually through the `kvm` group), unprivileged user
  namespaces, `ip` and `mke2fs`. The runner is **not** root. It says at
  start-up what is missing.
- **Images** are pulled by the runner, without an engine, and unpacked by a VM
  into a disk kept per digest; one unused for `[cache] max_age_days` goes when
  the runner starts or makes another (`max_size_mb` doesn't count them). File
  capabilities are not kept.
- **The network** is `pasta`'s: a job reaches what the host reaches, but not
  what listens on the host's loopback.
- **Services** run in the job's VM, each in namespaces and at an address of
  its own: the job reaches them by name, on any port, 20 at most.
- **Docker actions** run in the job's VM too. A Dockerfile is built by BuildKit
  (`builder_image`, pulled the first time): a local action's in the job's VM,
  a repository's in a VM of its own, and its image is kept for later jobs.
- **Checkout** in an image without git runs in `git_image`, in the job's VM, as
  the Docker executor does.
- **Docker in the job** is a service, which needs no privilege of the host's:

  ```yaml
  image: docker:29-cli
  services:
    docker:
      image: docker:29-dind
      env: { DOCKER_TLS_CERTDIR: "" }
      health: { cmd: docker info }
  env: { DOCKER_HOST: tcp://docker:2375 }
  ```

- **As a service** of systemd, for a user of its own (`install` makes the shell
  executor's, which is root's). `Delegate=yes` lets it give each VM a cgroup,
  which limits the VMM and pasta too; without, the guest's CPUs and memory
  still are its VM's:

  ```ini
  [Service]
  User=forgust-runner
  SupplementaryGroups=kvm
  Delegate=yes
  ExecStart=/usr/local/bin/forgust-runner run
  Restart=on-failure
  TimeoutStopSec=3600
  KillMode=mixed
  ```

- **Not there yet:** snapshots (every job boots its VM), arm64.

## Shell executor

For hosts without containers or KVM (most cloud VMs, bench machines):
jobs without an image (`runs-on:` tags, no `image:`) run on this host.
**No isolation:** a job's steps can do whatever `[shell] user` can, with
the host's network. Trusted code only. Every job of the runner runs as
that one user: a job can read another's environment (its token and
secrets), its workspace, and what an earlier one left in the user's home.
Serve only projects that trust each other: register it as a project's or
a group's runner, not the instance's.

- **The runner** runs as root on the host itself (not in its image: the
  host would then be the container), with `[shell] slots` set, as
  [`install`](#install-on-a-host) does. It refuses to start the shell executor otherwise,
  or when `user` is root or its own user: a job could then read the
  runner's key and caches. `[cache] dir` (caches, functions, actions, git
  mirrors) is made private to the runner (`0700`): a job reads none of
  another project's; the Node of `node_dir` stays readable.
- **The job user** (`useradd --system --create-home forgust-ci`) runs the
  agent and the steps, with its home and groups, and a plain environment
  (`PATH`, `HOME`, `USER`, `LANG`) under the job's variables. What the
  steps need (compilers, tools) is installed on the host for that user.
- **`[shell] dir`** is the shell executor's alone (the runner refuses to
  start when it holds anything but jobs' directories: what a crash left
  there is removed).
- **Per job:** a directory `<dir>/<job id>` owned by that user:
  `workspace` (the steps' working directory), `tmp` (`TMPDIR`), `out`
  (the agent's packed transfers). The agent runs in a session of its own;
  when the job ends, every process left in it is killed (a daemon that
  called `setsid` escapes), and the directory removed. What a crash left
  goes when the runner starts again.
- **Checkout** uses the host's `git`, starting from the runner's mirror as
  in Docker. Caches, artifacts, functions, composite and JavaScript actions
  (on the runner's Node, `node_dir`, which the job user must be able to
  read) work as in a container. **Services** can't be set on such a job,
  and **Docker actions** fail, saying so.
- **Routing:** the runner announces its host slots apart from its Docker
  ones; the server sends it only jobs without an image, and jobs without an
  image only to runners with a host executor. Its tags pick which jobs.

### Install on a host

In "Add a runner", on a group's or a project's page, choose "On the machine
itself" and give it a tag, which its jobs ask for (`runs-on: [bench]`). The
command to paste, on a Linux machine with systemd, `curl` and `git`, is:

```sh
d=$(mktemp -d) && curl -fsSL \
  https://github.com/forgust-dev/forgust/releases/download/v0.17.0/forgust-runner-0.17.0-linux-$(uname -m).tar.gz \
  | tar -xz -C "$d" &&
sudo "$d/bin/forgust-runner" install \
  --url https://git.example.com \
  --token fgrt-…
rm -rf "$d"
```

The archive, one for `x86_64` and one for `aarch64`, holds both binaries and
the Node of JavaScript actions, in `bin/` and `lib/forgust-runner/`. That Node
is its glibc build: on a machine with musl alone (Alpine), JavaScript actions
fail, saying so. It is unpacked apart, then `install`:

- puts the binaries in `/usr/local/bin` and the Node in
  `/usr/local/lib/forgust-runner`, where the service runs them;
- makes `forgust-ci`, the user the jobs run as, unless the machine has it;
- registers the runner and writes its `config.toml`: two jobs at once, none
  in Docker, their directories and the caches in `/var/lib/forgust-runner`;
- writes `forgust-runner.service` and starts it: the runner starts with the
  machine, and when it is stopped, its jobs finish first.

It looks for what the machine lacks before it spends the token: refused, the
same command works once that is there. A machine whose runner runs stays that
runner, its files untouched. One whose runner `install` did not set up (by
hand, under a service of its own) is refused too. One whose runner no longer
does (stopped, deleted, its token reset) becomes the new one, and what the old
one kept in `/var/lib/forgust-runner` goes.

Each file of a release has its checksum in `forgust-runner-<version>.sha256`
and a signed build provenance, as the images have. To check the archive
before it is unpacked, put this in place of the command's first three lines:

```sh
v=0.17.0; archive=forgust-runner-$v-linux-$(uname -m).tar.gz
base=https://github.com/forgust-dev/forgust/releases/download/v$v
curl -fsSLO $base/$archive
curl -fsSL $base/forgust-runner-$v.sha256 | sha256sum -c --ignore-missing
gh attestation verify $archive --repo forgust-dev/forgust
d=$(mktemp -d) && tar -xzf $archive -C "$d" &&
```

To **upgrade** it, once the server is (it takes runners of its own minor
version and of the one before), with the server's version in the address.
The old Node goes first: unpacking over it would keep the files the new one
no longer has.

```sh
v=0.17.0
sudo systemctl stop forgust-runner    # its jobs finish first
sudo rm -r /usr/local/lib/forgust-runner
curl -fsSL https://github.com/forgust-dev/forgust/releases/download/v$v/forgust-runner-$v-linux-$(uname -m).tar.gz \
  | sudo tar -xz -C /usr/local
sudo systemctl start forgust-runner
```

To **remove** it, delete it on its page, then:

```sh
sudo systemctl disable --now forgust-runner
sudo rm -r /etc/systemd/system/forgust-runner.service /etc/forgust-runner /var/lib/forgust-runner \
  /usr/local/bin/forgust-runner /usr/local/bin/forgust-runner-agent /usr/local/lib/forgust-runner
sudo userdel -r forgust-ci
```

A machine with Docker can be both kinds, as two runners, each added by its
own command.

**By hand**, on a machine without systemd: unpack the archive, then

```sh
sudo useradd --system --create-home --shell /usr/sbin/nologin forgust-ci
sudo forgust-runner register --url https://git.example.com --token fgrt-…
sudo tee -a /etc/forgust-runner/config.toml <<'TOML'

[shell]
slots = 2
user = "forgust-ci"
TOML
```

and have the machine's own services run `forgust-runner run` as root, and
[stop it](#stopping) with SIGTERM. Without Docker on the host (no
`[docker] host`, no `DOCKER_HOST`, no `/var/run/docker.sock`), the runner
says so when it starts and runs its shell executor alone: it takes only jobs
without an image (`[docker] slots = 0`, as `install` writes, makes that the
plan). An engine that is configured but doesn't answer still stops it.
