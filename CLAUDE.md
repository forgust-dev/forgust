# Commands
- Format and lint (CI's lint job): `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings`
- One crate's tests: `cargo test -p forgust-ci-config` (or any crate but the server)
- Server unit tests of one module: `cargo test -p forgust-server --lib ci::reports`
- One server integration test: `cargo test -p forgust-server --test m7_ci junit_reports_in_pipelines_and_merge_requests`
- Web typecheck: `cd web && npm run typecheck`
- One browser spec: `cd web && npx playwright test ci-reports`, against a scratch server (web/e2e/README.md)
- After changing a query: `cargo sqlx prepare --workspace -- --all-targets`, then commit `.sqlx/`
- After changing the v1 API: `cargo run -p forgust-server -- openapi > web/openapi.json && (cd web && npm run gen:api)`, then commit both

# Testing
- Run only the tests of what changed (the module, the integration file of that area, the one spec), never `cargo test --workspace` or the whole Playwright suite: CI runs everything, in shards, with real runners and both viewports
- Tests that need S3, SMTP, real runners or scanners (`services.rs`, `m4_runner`, `m5_tools`) only when that code changed

# Gotchas
- Integration tests and `sqlx prepare` need `DATABASE_URL` on a freshly migrated scratch database of the dev Postgres: `postgres://forgust:forgust@localhost:5440/<scratch>` (`CREATE DATABASE`, then `sqlx migrate run --source crates/forgust-db/migrations`); drop it when done
- Never use the dev database `forgust` for that: it holds migrations of old branches, and a prepare against it deletes `.sqlx/` (`git checkout -- .sqlx` restores it)
- Migrations are keyed by their version number alone and main adds some the same days: after merging or rebasing main, `ls crates/forgust-db/migrations | sed 's/_.*//' | sort | uniq -d` must print nothing
- `web/openapi.json` and `web/src/api/schema.d.ts` are checked by a unit test (`api::openapi`) and by CI: regenerate them with the API

# Commits
- Conventional Commits, lower case, subject only (`feat: …`, `fix: …`), with `git commit -s` (DCO)
- A pull request discloses AI assistance in its description
