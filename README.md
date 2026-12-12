<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/images/forgust-logo-dark.png" />
    <img src=".github/images/forgust-logo-light.png" alt="Forgust" width="300" />
  </picture>
</p>

A fast, self-hosted code forge written in Rust: Git hosting, code review, issues,
CI/CD, a container registry and Pages in a single binary next to Postgres. Bring your
existing pipelines and runners, import your projects, and keep your team's whole
workflow on your own servers.

[![CI](https://github.com/forgust-dev/forgust/actions/workflows/ci.yml/badge.svg)](https://github.com/forgust-dev/forgust/actions/workflows/ci.yml)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://www.rust-lang.org/)
[![PostgreSQL 17+](https://img.shields.io/badge/postgres-17%2B-336791.svg)](https://www.postgresql.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

## Screenshots
<table>
  <tr>
    <td align="center"><a href=".github/images/code-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/code-dark.webp"/><img src=".github/images/code-light.webp" alt="Repository"/></picture></a><br/><sub>Repository</sub></td>
    <td align="center"><a href=".github/images/merge-request-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/merge-request-dark.webp"/><img src=".github/images/merge-request-light.webp" alt="Merge request"/></picture></a><br/><sub>Merge request</sub></td>
    <td align="center"><a href=".github/images/diff-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/diff-dark.webp"/><img src=".github/images/diff-light.webp" alt="Code review"/></picture></a><br/><sub>Code review</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/pipeline-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/pipeline-dark.webp"/><img src=".github/images/pipeline-light.webp" alt="Pipeline"/></picture></a><br/><sub>Pipeline</sub></td>
    <td align="center"><a href=".github/images/login-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/login-dark.webp"/><img src=".github/images/login-light.webp" alt="Sign in"/></picture></a><br/><sub>Sign in</sub></td>
    <td align="center"><a href=".github/images/security-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/security-dark.webp"/><img src=".github/images/security-light.webp" alt="Security findings"/></picture></a><br/><sub>Security findings</sub></td>
  </tr>
</table>

<details>
<summary>More screenshots</summary>

<table>
  <tr>
    <td align="center"><a href=".github/images/job-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/job-dark.webp"/><img src=".github/images/job-light.webp" alt="Job log"/></picture></a><br/><sub>Job log</sub></td>
    <td align="center"><a href=".github/images/dashboard-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/dashboard-dark.webp"/><img src=".github/images/dashboard-light.webp" alt="Home"/></picture></a><br/><sub>Home</sub></td>
    <td align="center"><a href=".github/images/file-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/file-dark.webp"/><img src=".github/images/file-light.webp" alt="Source file"/></picture></a><br/><sub>Source file</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/commits-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/commits-dark.webp"/><img src=".github/images/commits-light.webp" alt="Commits"/></picture></a><br/><sub>Commits</sub></td>
    <td align="center"><a href=".github/images/merge-requests-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/merge-requests-dark.webp"/><img src=".github/images/merge-requests-light.webp" alt="Merge requests"/></picture></a><br/><sub>Merge requests</sub></td>
    <td align="center"><a href=".github/images/issues-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/issues-dark.webp"/><img src=".github/images/issues-light.webp" alt="Issues"/></picture></a><br/><sub>Issues</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/environments-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/environments-dark.webp"/><img src=".github/images/environments-light.webp" alt="Environments"/></picture></a><br/><sub>Environments</sub></td>
    <td align="center"><a href=".github/images/releases-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/releases-dark.webp"/><img src=".github/images/releases-light.webp" alt="Releases"/></picture></a><br/><sub>Releases</sub></td>
    <td align="center"><a href=".github/images/registry-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/registry-dark.webp"/><img src=".github/images/registry-light.webp" alt="Container registry"/></picture></a><br/><sub>Container registry</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/group-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/group-dark.webp"/><img src=".github/images/group-light.webp" alt="Group"/></picture></a><br/><sub>Group</sub></td>
    <td align="center"><a href=".github/images/user-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/user-dark.webp"/><img src=".github/images/user-light.webp" alt="User profile"/></picture></a><br/><sub>User profile</sub></td>
    <td align="center"><a href=".github/images/settings-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/settings-dark.webp"/><img src=".github/images/settings-light.webp" alt="Project settings"/></picture></a><br/><sub>Project settings</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/profile-security-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/profile-security-dark.webp"/><img src=".github/images/profile-security-light.webp" alt="Password, 2FA and passkeys"/></picture></a><br/><sub>Password, 2FA and passkeys</sub></td>
    <td align="center"><a href=".github/images/admin-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/admin-dark.webp"/><img src=".github/images/admin-light.webp" alt="Admin overview"/></picture></a><br/><sub>Admin overview</sub></td>
    <td align="center"><a href=".github/images/admin-users-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/admin-users-dark.webp"/><img src=".github/images/admin-users-light.webp" alt="Admin users"/></picture></a><br/><sub>Admin users</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/admin-runners-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/admin-runners-dark.webp"/><img src=".github/images/admin-runners-light.webp" alt="Admin runners"/></picture></a><br/><sub>Admin runners</sub></td>
    <td align="center"><a href=".github/images/admin-storage-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/admin-storage-dark.webp"/><img src=".github/images/admin-storage-light.webp" alt="Admin storage"/></picture></a><br/><sub>Admin storage</sub></td>
    <td align="center"><a href=".github/images/admin-health-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/admin-health-dark.webp"/><img src=".github/images/admin-health-light.webp" alt="Admin health"/></picture></a><br/><sub>Admin health</sub></td>
  </tr>
</table>
</details>

## Quick start

```bash
# Download the compose.yml
curl -O https://raw.githubusercontent.com/forgust-dev/forgust/main/compose.yml

# Start Forgust and Postgres
docker compose up -d

# Print the one-time link that creates the first administrator
docker compose logs forgust | grep setup
```

The app is available at **http://localhost:8080**.

### Production

The same `compose.yml` runs the published image (amd64 and arm64). Every setting has
a default, changed in a `.env` file next to it:

```bash
FORGUST_URL=https://git.example.com   # what browsers type, behind your https reverse proxy
FORGUST_SSH=git.example.com:2222      # what git clients type for SSH
FORGUST_TRUSTED_PROXIES=[172.18.0.1/32]  # the reverse proxy's address, as Forgust sees it (see below)
FORGUST_METRICS_TOKEN=                # for Prometheus (bearer token); empty, /metrics is off
POSTGRES_PASSWORD=ChangeMe2Something  # before the first start: letters and digits only
FORGUST_SMTP_URL=smtps://user:pass@smtp.example.com:465
FORGUST_EMAIL_FROM="Forgust <git@example.com>"
FORGUST_HTTP_PORT=8080                # host ports
FORGUST_SSH_PORT=2222
FORGUST_HTTP_BIND=127.0.0.1           # plain http only for a proxy on this host
```

- **Plain http stays local:** the http port is published on `127.0.0.1` only, for a
  reverse proxy on the same host; set `FORGUST_HTTP_BIND=0.0.0.0` when the proxy is on
  another machine, and firewall it (Docker's published ports bypass ufw).
- **Behind a reverse proxy:** Forgust believes `X-Forwarded-For` only from
  `FORGUST_TRUSTED_PROXIES`. In Docker the proxy never connects from loopback: a proxy
  on the host comes through the gateway of Forgust's network, one in a container from
  that container's address (both in `docker network inspect forgust_default`). List that
  one address, not a whole range: any container in a trusted range can name its own
  client address. Left out, every visitor shares the proxy's address, and one client's
  failed sign-ins lock everyone out. The server logs a warning when it sees forwarding
  headers from a proxy it does not trust.
- **Verify the image:** releases are signed and carry an SBOM, see
  [SECURITY.md](SECURITY.md#verifying-a-release).
- **Configuration:** every key in [`forgust.example.toml`](forgust.example.toml) can
  be set as `FORGUST_<SECTION>__<KEY>` in the server's `environment:`; OIDC providers
  go in `[oidc.<name>]`.
- **CI:** `.gitlab-ci.yml` jobs run on stock GitLab runners, registered with a token from
  Admin > Runners (`gitlab-runner register --url https://git.example.com --token <token>`);
  `.forgust/workflows` jobs run on [Forgust runners](crates/forgust-runner/README.md)
  (see [which runner for which file](crates/forgust-workflows/README.md#which-runner-for-which-file)).
  Job containers clone from `FORGUST_URL`, so it must not be `localhost`.
- **Security keys and passkeys** are bound to the host of `server.external_url`, which
  must be served over https (or be `localhost`); they are off otherwise. On a move to
  another host they stop working: people sign in with their password and a recovery
  code (or an administrator resets their two-factor authentication), then add them
  again. See [SECURITY.md](SECURITY.md#signing-in).
- **Backups:** `forgust backup --output DIR` and `forgust restore --input DIR` cover
  the database and the repositories. Also keep `/var/lib/forgust/secret.key`, the
  SSH host key next to it, and the S3 bucket if you use one.

## Features
### 📦 Code
- Git over HTTP and SSH, Git LFS with file locking
- SHA-256 repositories, chosen when a project is created (an import keeps its source's
  format); git can't mirror between SHA-1 and SHA-256, so they mirror only to and from
  SHA-256 repositories
- Fast code browsing: tree, blame, history, compare, syntax highlighting
- File previews: 3D models (STL, OBJ, glTF, GLB) to turn and zoom, CSV and TSV files as tables
- Smart View: the code as blocks (packages, images, services, database schemas, Helm
  charts, Kubernetes, Ansible, Terraform and Pulumi, the CI), what each needs and who to ask
  about it, found from the manifests and the history by [assay](crates/forgust-assay):
  turned on per project, a job on the instance's runners maps each new commit of the default
  branch and of open merge requests with the assay image, which maps any repository in CI
- Code search across projects: exact text or regular expressions, filters by path,
  file name and language, only in code you can read
- Go to definition and find references in files and merge request diffs (both sides):
  exact, with each symbol's documentation, from a SCIP index a CI job uploads
  (`artifacts:reports:scip`: rust-analyzer, scip-typescript, scip-python, scip-java,
  scip-go), used for later commits on the files they did not change; otherwise
  search-based, with tree-sitter, for Rust, TypeScript, JavaScript, Python, Go, Java, C,
  C++, C#, Ruby and PHP; Ctrl/⌘-click goes straight to a single definition
- Markdown as GitHub renders it: the HTML a README holds (sanitized), highlighted code, links to its sections, diagrams (Mermaid), math, alerts and emoji shortcodes
- Edit files, create branches and tags from the browser
- Protected branches and tags, push rules, signed-commit verification (GPG and SSH)
- Releases with notes and attached files
- How to install a public project's packages on its Overview (`cargo install`, `npm install`,
  `uv add`…), read from its default branch, each command verified once crates.io, npm or
  PyPI says the package is the project's (the server asks them about public projects' names
  only; Admin > Settings turns it off). Maintainers see why a command is left out, add a
  package its README does not name, and show one the registry cannot verify (an instance
  without the Internet, a registry of its own): marked "not verified"

### 🔍 Code review
- Merge requests with threaded line and multi-line comments
- Suggestions the author applies in one click
- Approvals, `CODEOWNERS`, and merge checks (pipeline, approvals, threads, security)
- Stacked merge requests, merge trains, auto-merge when every check passes
- Keyboard-driven review: `j`/`k` to move, `c` to comment
- AI review on request, with any OpenAI-compatible endpoint (a local model works):
  comments from a bot that never approves, each checked against the diff before
  it is posted, some with a change to apply in one click. The review runs in
  CI with the [reviewer image](crates/forgust-reviewer), released with Forgust.
  Off until an administrator sets the endpoint the code is sent to

### 🗂️ Planning
- Issues with labels, milestones, due dates, assignees and templates
- Confidential issues (only Reporters and up, the author and the assignees see them)
  and internal comments on issues and merge requests (only Reporters and up)
- Mentions, `#12` and `!45` references, to-dos and a Home page of what is waiting
  for you
- Emoji reactions, stars (the projects you star come first in the project switcher and on
  your Projects page), watching projects, per-project notification levels
- A live notification inbox in the app, with a switch per kind of notification for
  the app and for email
- Analytics per project and per group: time to first response and to first review, time to merge,
  open issues and merge requests by age, activity per week, release cadence, time from
  merge to release; contributors (new and returning, how many wrote half the commits; one
  person per account or name, the repository's `.mailmap` applied, bots apart) and reviewers;
  per project, opt-in, the same numbers in the Prometheus metrics
- A built-in bot for commands in comments, written as GitLab's quick actions:
  `/label ~bug`, `/assign @alice`, `/milestone`, `/cc`, `/hold`, `/retest`,
  `/rebase`, `/merge`. A `.forgust/bot.toml` in the repository says who else may
  run each one (the author, code owners, a role)
- The bot labels merge requests by the same file's rules: the paths they
  change, their size (`size/XS` … `size/XL`) and the type of their title
  (`fix: …`)
- And it asks for reviews: the code owners of the changed files first, then
  people or groups in turn (or whoever has the fewest reviews open), skipping
  those listed as away

### ⚙️ CI/CD
- Pipelines with stages and `needs` graphs, live logs, artifacts, JUnit test reports,
  line coverage (Cobertura, JaCoCo) on merge request diffs, coverage badges
- CI analytics per project and per group: pipeline durations and success rates, failing and slow
  jobs, runner wait by tags, the critical path of a pipeline, coverage history, cache hits
- Runs on GitLab Runner (any executor; Docker is tested): `.gitlab-ci.yml` files work
  unchanged within a documented subset, and anything outside it fails with a clear
  error
- Or on Forgust's own runner, with [`.forgust/workflows`](crates/forgust-workflows/README.md):
  jobs without stages, matrices, service health checks, timestamped logs, artifacts
  and caches kept on each runner host and shared through the server (straight to S3),
  step outputs and `${{ steps.… }}` / `${{ secrets.… }}` evaluated inside the job, and
  GitHub's step files and workflow commands (`GITHUB_OUTPUT`, `::add-mask::`, `::group::`)
- Schedules, manual and delayed jobs, child pipelines, `resource_group`, `id_tokens`
- Environments and deployments, Pages, a built-in container registry
- Built-in dependency updates (Renovate), no bot account or token to set up

### 🔐 Security
- Built-in scanners (code, secrets, dependencies, containers, infrastructure as code)
  with a Security tab, merge request checks and alerts; their vulnerability databases
  can live on the server, for installs without internet access
- An SBOM (CycloneDX and SPDX) of each new tag, attached to its release
- OIDC sign-in, passkeys, two-factor authentication (an authenticator app or security
  keys, with recovery codes), personal, project and deploy tokens
- Session policy: an idle timeout and a maximum lifetime; everyone sees where they
  are signed in and signs out a device
- Strict CSP, an image proxy for Markdown images, rate limits

### 🛠️ Administration
- Overview with activity and CI statistics
- Users: block, reset two-factor, sign out a session or every one, impersonate (audited)
- Storage by kind and by project, quotas per group and project
- Runners, background jobs, health checks and backups from the UI
- An instance banner, and a notice to administrators when a new release is out (can
  be turned off); the version hidden from people not signed in unless turned on

### 🔌 Integrations
- Import from GitLab, GitHub, Gitea and Forgejo, one project or a whole user or
  organization: repositories, merge requests, issues (confidential ones stay
  confidential, internal notes internal), labels, CI/CD variables, members; a dry run
  first, resumable; optionally kept in sync afterwards
- Repository mirrors, to or from any forge over http(s): pulled on a schedule (the
  repository is then read-only here), or pushed after every change
- Webhooks, also formatted for Slack, Discord, Matrix, Mattermost and Teams;
  confidential issues and internal comments only go to hooks that ask for their own
  events
- A GitLab-compatible `/api/v4` subset, so Renovate and `glab` work
- An MCP server for AI assistants, with OAuth sign-in and typed answers; its optional
  code mode (`search_api`, `execute_api`) gives assistants the whole `/api/v1` through
  scripts that run in a sandbox on the server

### Importing projects

| From | Self-hosted, oldest version | Access token |
| --- | --- | --- |
| GitLab (gitlab.com or self-managed) | 12.10 | `read_api`, `read_repository` |
| GitHub (github.com or Enterprise Server) | Enterprise Server 3.9 | classic `repo`, or fine-grained read access to contents, issues, pull requests and metadata |
| Gitea (gitea.com or self-hosted) | 1.22 | `read:repository`, `read:issue`, `read:user`, `read:organization` |
| Forgejo (Codeberg or self-hosted) | 8.0 | the same as Gitea |

A server that says an older version is refused before anything is read. These are the
oldest versions with every API the importer uses; run a version the forge still
maintains. Public projects import without a token. What each source cannot hand over
(Actions secrets, GitHub's resolved threads, wikis, releases, packages) is listed by
the dry run.

A project's repository can also be mirrored (Settings > Repository > Mirroring):
pulled from another repository every 15 minutes to once a day, its branches and tags
replacing the project's (nobody can push, commit or merge there while it is a mirror),
or pushed to up to ten others after every change, forced, with branches deleted here
deleted there unless only protected branches are pushed. Issues, merge requests and
LFS objects are not mirrored. Addresses on a private network are refused unless
`features.imports_allow_local` is on.

## Performance

Measured on a 12-vCPU development machine, p95 with one client, release build:

| | |
| --- | --- |
| Repository tree, highlighted 2,000-line file, commit diff, blame | 1–4 ms |
| Merge request page and first diff page of a 1,000-file merge request | 1–5 ms |
| Issue list and issue page in a project with 2,000 issues | 3–8 ms |
| Search of projects, issues and merge requests by title, 2,000 issues | 12–24 ms |
| `ls-refs` with a prefix on a repository with 1M refs | 3 ms |
| Code search in a 2,000-file repository (text one file has, text every file has) | 9–20 ms |
| Code search in the Linux kernel, 97,000 files (plain text, a regular expression) | 30–150 ms |
| Pipeline created → job picked up by a runner | 24–40 ms |

Pushing one branch to a 1M-ref repository is the one speed target still missed (3.1 s
against 300 ms).

## Status

Forgust is young (0.11) and built for private teams first. Not there yet: forks and
merge requests from forks, wikis, snippets, package registries, issue boards, system
hooks, and SAML or LDAP sign-in.
Code search covers each project's default branch, not other branches or tags; search-based go
to definition finds the files to look in by that branch's index, and reads them at the commit
shown. Exact navigation needs a CI job that uploads a SCIP index; a project keeps its 20 newest.

## Tech stack
| Layer | Technology |
|---|---|
| Backend | Rust + axum + tokio + sqlx |
| Git | git (writes and transfer) + gitoxide (hot reads), russh for SSH |
| Frontend | React 19 + TypeScript + Vite + TanStack Query |
| Database | PostgreSQL 17+ |
| Job queue | graphile_worker (on PostgreSQL) |
| Storage | Local disk or S3-compatible object storage |

## Development
Contributions are welcome: open an issue first, then see
[CONTRIBUTING.md](CONTRIBUTING.md) (commits are signed off under the DCO). Report
security problems privately, as [SECURITY.md](SECURITY.md) explains.

### AI transparency disclosure
AI-assisted contributions are accepted, but must be disclosed on the PR. The same
quality and security bar applies regardless of how the code was written.

## License

[MIT](LICENSE). GitLab is a trademark of GitLab Inc.; Forgust is not affiliated with
GitLab.
