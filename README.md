<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/images/forgust-logo-dark.png" />
    <img src=".github/images/forgust-logo-light.png" alt="Forgust" width="300" />
  </picture>
</p>

A fast, self-hosted code forge written in Rust: Git hosting, code review, issues,
CI/CD, a container registry and Pages in a single binary next to Postgres. Import your
projects and keep your team's whole workflow on your own servers.

[![CI](https://github.com/forgust-dev/forgust/actions/workflows/ci.yml/badge.svg)](https://github.com/forgust-dev/forgust/actions/workflows/ci.yml)
[![Rust 1.101+](https://img.shields.io/badge/rust-1.101%2B-orange.svg)](https://www.rust-lang.org/)
[![PostgreSQL 17 to 19](https://img.shields.io/badge/postgres-17--19-336791.svg)](https://www.postgresql.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Docs](https://img.shields.io/badge/docs-forgust.dev-blue.svg)](https://forgust.dev/docs)

**Documentation:** [forgust.dev/docs](https://forgust.dev/docs)

## Screenshots
<table>
  <tr>
    <td align="center"><a href=".github/images/code-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/code-dark.webp"/><img src=".github/images/code-light.webp" alt="Repository"/></picture></a><br/><sub>Repository</sub></td>
    <td align="center"><a href=".github/images/commits-tree-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/commits-tree-dark.webp"/><img src=".github/images/commits-tree-light.webp" alt="Commit graph"/></picture></a><br/><sub>Commit graph</sub></td>
    <td align="center"><a href=".github/images/merge-request-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/merge-request-dark.webp"/><img src=".github/images/merge-request-light.webp" alt="Merge request"/></picture></a><br/><sub>Merge request</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/diff-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/diff-dark.webp"/><img src=".github/images/diff-light.webp" alt="Code review"/></picture></a><br/><sub>Code review</sub></td>
    <td align="center"><a href=".github/images/pipeline-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/pipeline-dark.webp"/><img src=".github/images/pipeline-light.webp" alt="Pipeline"/></picture></a><br/><sub>Pipeline</sub></td>
    <td align="center"><a href=".github/images/security-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/security-dark.webp"/><img src=".github/images/security-light.webp" alt="Security findings"/></picture></a><br/><sub>Security findings</sub></td>
  </tr>
</table>

<details>
<summary>More screenshots</summary>

<table>
  <tr>
    <td align="center"><a href=".github/images/dashboard-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/dashboard-dark.webp"/><img src=".github/images/dashboard-light.webp" alt="Home"/></picture></a><br/><sub>Home</sub></td>
    <td align="center"><a href=".github/images/smart-view-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/smart-view-dark.webp"/><img src=".github/images/smart-view-light.webp" alt="Smart View"/></picture></a><br/><sub>Smart View</sub></td>
    <td align="center"><a href=".github/images/commits-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/commits-dark.webp"/><img src=".github/images/commits-light.webp" alt="Commits"/></picture></a><br/><sub>Commits</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/compare-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/compare-dark.webp"/><img src=".github/images/compare-light.webp" alt="Compare"/></picture></a><br/><sub>Compare</sub></td>
    <td align="center"><a href=".github/images/file-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/file-dark.webp"/><img src=".github/images/file-light.webp" alt="Source file"/></picture></a><br/><sub>Source file</sub></td>
    <td align="center"><a href=".github/images/issues-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/issues-dark.webp"/><img src=".github/images/issues-light.webp" alt="Issues"/></picture></a><br/><sub>Issues</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/merge-requests-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/merge-requests-dark.webp"/><img src=".github/images/merge-requests-light.webp" alt="Merge requests"/></picture></a><br/><sub>Merge requests</sub></td>
    <td align="center"><a href=".github/images/merged-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/merged-dark.webp"/><img src=".github/images/merged-light.webp" alt="How far a change got"/></picture></a><br/><sub>How far a change got</sub></td>
    <td align="center"><a href=".github/images/environments-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/environments-dark.webp"/><img src=".github/images/environments-light.webp" alt="Environments"/></picture></a><br/><sub>Environments</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/job-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/job-dark.webp"/><img src=".github/images/job-light.webp" alt="Job log"/></picture></a><br/><sub>Job log</sub></td>
    <td align="center"><a href=".github/images/workflow-check-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/workflow-check-dark.webp"/><img src=".github/images/workflow-check-light.webp" alt="Workflow check"/></picture></a><br/><sub>Workflow check</sub></td>
    <td align="center"><a href=".github/images/analytics-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/analytics-dark.webp"/><img src=".github/images/analytics-light.webp" alt="CI analytics"/></picture></a><br/><sub>CI analytics</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/releases-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/releases-dark.webp"/><img src=".github/images/releases-light.webp" alt="Releases"/></picture></a><br/><sub>Releases</sub></td>
    <td align="center"><a href=".github/images/registry-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/registry-dark.webp"/><img src=".github/images/registry-light.webp" alt="Container registry"/></picture></a><br/><sub>Container registry</sub></td>
    <td align="center"><a href=".github/images/registry-image-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/registry-image-dark.webp"/><img src=".github/images/registry-image-light.webp" alt="Container image"/></picture></a><br/><sub>Container image</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/package-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/package-dark.webp"/><img src=".github/images/package-light.webp" alt="Python package"/></picture></a><br/><sub>Python package</sub></td>
    <td align="center"><a href=".github/images/machine-access-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/machine-access-dark.webp"/><img src=".github/images/machine-access-light.webp" alt="Machine access"/></picture></a><br/><sub>Machine access</sub></td>
    <td align="center"><a href=".github/images/settings-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/settings-dark.webp"/><img src=".github/images/settings-light.webp" alt="Project settings"/></picture></a><br/><sub>Project settings</sub></td>
  </tr>
  <tr>
    <td align="center"><a href=".github/images/group-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/group-dark.webp"/><img src=".github/images/group-light.webp" alt="Group"/></picture></a><br/><sub>Group</sub></td>
    <td align="center"><a href=".github/images/user-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/user-dark.webp"/><img src=".github/images/user-light.webp" alt="User profile"/></picture></a><br/><sub>User profile</sub></td>
    <td align="center"><a href=".github/images/login-dark.webp"><picture><source media="(prefers-color-scheme: dark)" srcset=".github/images/login-dark.webp"/><img src=".github/images/login-light.webp" alt="Sign in"/></picture></a><br/><sub>Sign in</sub></td>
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
docker compose logs forgust | grep setup   # the one-time link that creates the first administrator, with a password or your SSO
```

Then open **http://localhost:8080**. To run it on a server:

- [Quick start](https://forgust.dev/docs/getting-started/quick-start)
- [First steps](https://forgust.dev/docs/getting-started/first-steps)
- [Configuration options](https://forgust.dev/docs/configuration/options)
- [Upgrading](https://forgust.dev/docs/deployment/upgrading)

## Features

### 📦 Code
- Git over HTTP and SSH (post-quantum key exchange), Git LFS with locking
- A push links to its branch's merge request, or to the page that opens one; a moved project's old address keeps working and gives the `git remote set-url` to run
- SHA-256 repositories
- Fast browsing: tree, blame, history, compare
- The branches by what they are to you: yours, the others in progress, those whose work is already in the default branch, deleted all at once, and those nobody has touched for months
- The tags as versions: what each one brought (features, fixes, breaking changes), where it runs, and what waits for the next one
- A branch's commits, a row per merge request, which unfolds its own, squashed or not: what production doesn't have yet, what broke the branch and for how long, what changed the Smart View's map, what is new since your last visit; and as a tree, the merge requests on their way in, the next one first, those that conflict with each other, each reviewed and merged in its place
- A project's languages and its lines of code, in all and per language, on its Overview
- Search issues, merge requests and projects by title, and the code by its text: in the project you are in, in its organization or everywhere
- Go to definition and find references (exact with SCIP, else tree-sitter)
- Previews of 3D models and CSV files
- Markdown as GitHub renders it, with Mermaid and math; a link to lines of a file at a commit shows the code itself
- [Smart View](crates/forgust-assay): the code's main parts first, what each needs, what the code runs with and is deployed with, also on the project's Overview; then every block, whatever its languages, with what is broken now and who to ask, the CI jobs, the test coverage, the tests and the open findings of each; on a merge request, a drawing of what it changes to an API (OpenAPI, Protocol Buffers, GraphQL) or to the database (SQL migrations), the blocks it may break and who to ask; and in a line wherever it helps: beside a folder, at the end of a finding, in the list of merge requests and in their diff
- Protected branches, push rules, signed commits
- Releases: what each one brought and where it runs, immutable if you want (their tag and files can't change), and install commands for public projects

### 🔍 Code review
- The open merge requests by whose turn it is: what waits for you, with the button that does it, and what the others wait for
- On its page, the steps left before the merge, the next one open; what is new since your last visit under a line
- Threaded line comments and one-click suggestions
- Who pushed what, what each push changed, and all that came since your review
- Approvals, `CODEOWNERS` and merge checks
- Before a merge, the other open merge requests it would put in conflict, and the files they share
- After it, how far the change got: its release, staging, production, each with its date
- Stacked merge requests, merge trains, auto-merge
- Keyboard-driven review
- AI review with any OpenAI-compatible endpoint: `/review`, `/describe`, `/labels` and `/ask`, asked for or by themselves on a new merge request, with pr-agent's prompts

### 🗂️ Planning
- Issues with labels, milestones and templates, by whose turn it is, or on a board that follows the work by itself: taken, in review, merged, in production
- From an issue: take it, make its branch, open its merge request, then see how far it got
- Milestones as a path or a calendar: what is late, what comes next, who has what is left
- Confidential issues and internal comments
- Mentions, to-dos and a live inbox
- Analytics per project and group
- A bot for `/label`, `/assign`, `/merge`…
- Revert a merged merge request, or revert and cherry-pick a commit, from its page: each opens a merge request
- Backports: `/backport release/1.2`, or a `backport/release/1.2` label, opens the merge request once the original is merged

### ⚙️ CI/CD
- [`.forgust/workflows`](crates/forgust-workflows/README.md) on [Forgust's runner](crates/forgust-runner/README.md)
- Reusable functions (`func.yml`) from the repository or a registry, pinned to their digest
- GitHub composite, JavaScript and Docker actions (`uses: owner/repo@ref`, `docker://image`) from GitHub, a mirror on the instance or any forge, pinned to a commit or digest; JavaScript ones run on a Node the runner ships, Docker ones beside the job, built by the runner from their Dockerfile
- Jobs start in containers the runner started ahead for their image, and check out from its mirror of the repository
- A runner's page shows its machine's processors, memory and disks, what its caches are and whose, the step of each job it runs, and what to look at (a disk nearly full, an old release)
- Jobs without an image run on the machine itself, where there is no Docker: one command makes it a runner
- Live logs, artifacts, caches, test and coverage reports
- Where the time went: a job's, step by step, and a pipeline's jobs on one clock
- Schedules, with what each did in the last week and will do in the next
- Environments, on their way to production: what runs in each and how far behind the default branch it is, what the next deployment brings, breaking changes first, what ran where these last two weeks, and a roll back that says what it takes away
- `[skip ci]` in a commit message: no pipeline for its push or merge request
- Pages
- A container registry, for images and Helm charts: each image with all its tags, what is in it, the job and commit it came from, and a cleanup that shows what it would remove
- A Python package registry in each project: publish with uv or twine, install with uv or pip, yank a version
- Built-in dependency updates (Renovate), scanners, SBOMs and AI review, run on the instance's Forgust runners; the Smart View's maps are made by the server itself

### 🔐 Security
- Built-in scanners: code, secrets, dependencies, containers, IaC
- An SBOM for each tag
- OIDC (alone if you want: no passwords), passkeys, two-factor authentication and access tokens
- A server, a script or an AI assistant gets an access of its own, by boxes to tick: the code, the registries or the whole project, to read or to change, until the day you choose
- Personal tokens describe themselves at `/api/v1/user/tokens/self`; the REST API and MCP identify revoked or expired personal tokens
- An optional secret storage, [OpenBao](https://openbao.org) or HashiCorp Vault: it wraps the key stored secrets are sealed with (which can then be rotated), holds the configuration's secrets, the CI jobs' and tokens in settings, gives jobs temporary credentials, and signs CI ID tokens and the commits Forgust makes
- Session policy, strict CSP, rate limits

### 🛠️ Administration
- Users, storage and quotas
- Runners, background jobs and health checks
- Backups from the UI
- The web app in English, French and Spanish ([to translate it](TRANSLATING.md))

### 🔌 Integrations
- Import from GitLab, GitHub, Gitea and Forgejo: a project's links to its own issues, files and commits lead here
- Repository mirrors, pulled or pushed
- Webhooks for Slack, Discord, Matrix, Mattermost and Teams
- A GitLab-compatible `/api/v4` for Renovate and `glab`
- An MCP server for AI assistants

## Performance

The same pages in four forges, on one machine with a repository of 2,000 files, a merge
request of 1,000 files and 2,000 issues: the time from a click until a real browser,
signed in, shows the page.

| | Forgust | Gitea | Forgejo | GitLab CE |
| --- | --- | --- | --- | --- |
| Repository home, with its README | **52 ms** | 90 ms | 54 ms | 459 ms |
| A 2,000-line file, highlighted | **76 ms** | 586 ms | 562 ms | 455 ms |
| Blame of that file | **82 ms** | 633 ms | 707 ms | 443 ms |
| Commit history | **50 ms** | 115 ms | 88 ms | 508 ms |
| A commit and its diff | **49 ms** | 120 ms | 74 ms | 354 ms |
| Diff of a 1,000-file merge request | **145 ms** | 314 ms | 220 ms | 456 ms |
| Issue list of 2,000 issues | **48 ms** | 96 ms | 71 ms | 610 ms |
| An issue | **49 ms** | 140 ms | 113 ms | 502 ms |
| Code search in the project | **49 ms** | 76 ms | 76 ms | 208 ms |
| Memory held after the run | **421 MB** | 296 MB | 259 MB | 10.9 GB |

The same pipelines on each forge's own runner (Docker, 8 jobs at once): the time
from `git push` until the pipeline is done, once its images and caches are in place.

| | Forgust | Gitea | Forgejo | GitLab CE |
| --- | --- | --- | --- | --- |
| A one-line job | **1.0 s** | 6.7 s | 4.6 s | 9.1 s |
| A job in a repository of 2,000 files (its checkout) | **886 ms** | 7.0 s | 5.0 s | 9.0 s |
| A job with a 200 MB cache (restored, then saved) | **1.3 s** | 6.1 s | 16.6 s | 9.9 s |
| Four jobs in a row (each passing 10 MB on to the next) | **3.8 s** | 29.5 s | 28.6 s | 39.2 s |
| A test suite in 4 shards (each with its database, and a JUnit report) | **4.9 s** | 10.1 s | 9.3 s | 16.8 s |
| 20 jobs of 2 s (more than the runner takes at once) | **11.3 s** | 24.5 s | 24.1 s | 47.8 s |

Forgust 0.14.0, Gitea 28.4.0, Forgejo 17.0.2, GitLab CE 19.6.2; forgust-runner 0.14.0, gitea-runner 6.2.1, forgejo-runner 12.13.3, gitlab-runner 19.6.2.
The median of 30 page loads and of 10 pipelines; how they were measured:
[forge-bench](https://github.com/forgust-dev/forgust.dev/tree/main/scripts/forge-bench).

## Status

Forgust is young (0.18) and built for private teams first. Not there yet: forks and
merge requests from forks, wikis, snippets, package registries other than Python's, issue
boards, system hooks, and SAML or LDAP sign-in. Code search covers each project's default
branch only.

## Tech stack
| Layer | Technology |
|---|---|
| Backend | Rust + axum + tokio + sqlx |
| Git | git (writes and transfer) + gitoxide (hot reads), russh for SSH |
| Frontend | React 19 + TypeScript + Vite + TanStack Query |
| Database | PostgreSQL 17 to 19 |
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
