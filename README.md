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
[![Docs](https://img.shields.io/badge/docs-forgust.dev-blue.svg)](https://forgust.dev/docs)

**Documentation:** [forgust.dev/docs](https://forgust.dev/docs)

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
curl -O https://raw.githubusercontent.com/forgust-dev/forgust/main/compose.yml
docker compose up -d                       # Forgust and Postgres
docker compose logs forgust | grep setup   # the one-time link that creates the first administrator
```

Then open **http://localhost:8080**. That is a trial on your machine: for a server with its
domain and https, follow the [quick start](https://forgust.dev/docs/getting-started/quick-start)
and the [first steps](https://forgust.dev/docs/getting-started/first-steps). The documentation also
covers [requirements](https://forgust.dev/docs/deployment/requirements),
[Docker](https://forgust.dev/docs/deployment/docker) (settings, backups),
[reverse proxy and TLS](https://forgust.dev/docs/deployment/reverse-proxy),
[upgrading](https://forgust.dev/docs/deployment/upgrading) and
[every configuration option](https://forgust.dev/docs/configuration/options). Releases are signed
and carry an SBOM: see [SECURITY.md](SECURITY.md#verifying-a-release).

## Features

- **📦 Code:** Git over HTTP and SSH, LFS with locking, SHA-256 repositories; fast browsing,
  blame and compare; previews of 3D models and CSV; Markdown as GitHub renders it; code search
  across projects; go to definition and find references, exact from a CI-uploaded SCIP index or
  search-based with tree-sitter; the [Smart View](crates/forgust-assay) of a repository's blocks;
  protected branches, push rules, signed-commit verification; releases; install commands for
  public projects, verified with crates.io, npm and PyPI
- **🔍 Code review:** threaded comments, suggestions, approvals and `CODEOWNERS`, merge checks,
  stacked merge requests, merge trains, auto-merge, keyboard-driven review, and opt-in AI review
  with any OpenAI-compatible endpoint
- **🗂️ Planning:** issues with labels, milestones and templates, confidential issues and internal
  comments, mentions and to-dos, a live inbox, analytics per project and group, and a bot for
  `/label`, `/assign`, `/merge`… that also labels merge requests and asks for reviews
- **⚙️ CI/CD:** `.gitlab-ci.yml` on stock GitLab runners, or [`.forgust/workflows`](crates/forgust-workflows/README.md)
  on [Forgust's runner](crates/forgust-runner/README.md); live logs, artifacts and caches, JUnit and
  coverage reports, CI analytics, schedules, environments and deployments, Pages, a container
  registry, and built-in dependency updates (Renovate)
- **🔐 Security:** built-in scanners (code, secrets, dependencies, containers, IaC) with merge
  request checks, an SBOM per tag, OIDC, passkeys and two-factor authentication, session policy,
  a strict CSP
- **🛠️ Administration:** users, storage and quotas, runners, background jobs, health checks and
  backups from the UI
- **🔌 Integrations:** import from GitLab, GitHub, Gitea and Forgejo (one project or a whole
  organization, kept in sync if you like), repository mirrors, webhooks (Slack, Discord, Matrix,
  Mattermost, Teams), a GitLab-compatible `/api/v4` subset for Renovate and `glab`, and an MCP
  server for AI assistants

| Import from | Self-hosted, oldest version | Access token |
| --- | --- | --- |
| GitLab (gitlab.com or self-managed) | 12.10 | `read_api`, `read_repository` |
| GitHub (github.com or Enterprise Server) | Enterprise Server 3.9 | classic `repo`, or fine-grained read access to contents, issues, pull requests and metadata |
| Gitea (gitea.com or self-hosted) | 1.22 | `read:repository`, `read:issue`, `read:user`, `read:organization` |
| Forgejo (Codeberg or self-hosted) | 8.0 | the same as Gitea |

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

Forgust is young (0.12) and built for private teams first. Not there yet: forks and
merge requests from forks, wikis, snippets, package registries, issue boards, system
hooks, and SAML or LDAP sign-in. Code search covers each project's default branch only.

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
