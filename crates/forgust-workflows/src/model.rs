//! A workflow as read from its file: checked, with positions kept so the
//! planner can point at the line when an expression fails.

use forgust_runner_protocol::job::{HealthCheck, PullPolicy, Shell};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::error::Pos;
use crate::expr::Expr;
use crate::refs::ActionRef;

#[derive(Debug, Clone, PartialEq)]
pub struct Workflow {
    /// Its path in the repository, e.g. `.forgust/workflows/ci.yml`.
    pub file: String,
    /// `name:`, or the file's name without extension.
    pub name: String,
    pub on: Triggers,
    /// `if:`: false makes no pipeline.
    pub condition: Option<Condition>,
    pub env: Vec<(String, Text)>,
    pub defaults: Defaults,
    /// `concurrency:`: one pipeline of the group runs at a time.
    pub concurrency: Option<Concurrency>,
    /// In file order.
    pub jobs: IndexMap<String, Job>,
}

/// GitHub's `concurrency:`. On a workflow: one pipeline of the group runs
/// at a time, the newest waits (or, with `cancel_in_progress`, cancels the
/// others). On a job: one job of the group runs at a time (a resource group),
/// and with `cancel_in_progress` it cancels those of older pipelines.
#[derive(Debug, Clone, PartialEq)]
pub struct Concurrency {
    pub group: Text,
    pub cancel_in_progress: bool,
}

/// A string that may hold `${{ }}` expressions, already checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub value: String,
    pub pos: Pos,
    /// e.g. `jobs.test.steps[0].run`
    pub path: String,
}

/// An `if:`, already parsed.
#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    pub expr: Expr,
    /// As written, for the runner to evaluate it.
    pub src: String,
    pub pos: Pos,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Defaults {
    pub image: Option<ImageSpec>,
    pub runs_on: Vec<Text>,
    pub shell: Option<Shell>,
    pub working_directory: Option<Text>,
}

// ---- triggers

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Triggers {
    pub push: Option<RefFilter>,
    /// `tag:`: a push of a tag, filtered by `tags` / `tags-ignore`.
    pub tag: Option<RefFilter>,
    pub merge_request: Option<MergeRequestFilter>,
    /// `schedule:`: cron lines (5 fields) in a time zone.
    pub schedule: Vec<Cron>,
    pub manual: Option<Manual>,
    pub workflow: Option<WorkflowFilter>,
    pub api: bool,
}

/// A `schedule:` line: on the default branch, it starts the workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    pub cron: String,
    /// IANA time zone, `UTC` by default.
    pub timezone: String,
}

/// Each filter is `None` when absent; `Some(vec![])` matches nothing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RefFilter {
    pub branches: Option<Vec<String>>,
    pub branches_ignore: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub tags_ignore: Option<Vec<String>>,
    pub paths: Option<Vec<String>>,
    pub paths_ignore: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MergeRequestFilter {
    /// The target branch.
    pub branches: Option<Vec<String>>,
    pub branches_ignore: Option<Vec<String>>,
    pub paths: Option<Vec<String>>,
    pub paths_ignore: Option<Vec<String>>,
    /// Empty: opened, updated and reopened.
    pub types: Vec<MergeRequestAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeRequestAction {
    Opened,
    Updated,
    Reopened,
}

impl MergeRequestAction {
    pub const ALL: &[(&str, MergeRequestAction)] = &[("opened", Self::Opened), ("updated", Self::Updated), ("reopened", Self::Reopened)];
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Manual {
    pub inputs: IndexMap<String, Input>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub kind: InputKind,
    pub description: Option<String>,
    pub required: bool,
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputKind {
    String,
    Boolean,
    Number,
    Choice(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkflowFilter {
    pub pos: Pos,
    /// Names of the workflows whose end triggers this one.
    pub workflows: Vec<String>,
    /// Empty: any.
    pub conclusions: Vec<String>,
}

// ---- jobs

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub key: String,
    pub pos: Pos,
    pub name: Option<Text>,
    pub needs: Vec<(String, Pos)>,
    /// Jobs of `needs` whose artifacts this one doesn't download
    /// (`{ job: build, artifacts: false }`).
    pub needs_no_artifacts: Vec<String>,
    /// Jobs of `needs` it runs without when they aren't planned (their
    /// `if:` was false): `{ job: lint, optional: true }`.
    pub needs_optional: Vec<String>,
    pub condition: Option<Condition>,
    /// `paths:` / `paths-ignore:`: planned only when the push or merge
    /// request changed a file they let through (GitLab's `rules:changes`).
    pub paths: Option<Vec<String>>,
    pub paths_ignore: Option<Vec<String>>,
    /// `exists:`: planned only when a file of the commit matches.
    pub exists: Option<Vec<String>>,
    pub when: JobWhen,
    pub allow_failure: AllowFailure,
    pub timeout_secs: Option<u64>,
    pub retry: Retry,
    pub matrix: Option<Matrix>,
    /// Empty: the workflow's `defaults.runs-on`.
    pub runs_on: Vec<Text>,
    /// None: the workflow's `defaults.image` (checked to exist).
    pub image: Option<ImageSpec>,
    pub services: Vec<ServiceSpec>,
    pub env: Vec<(String, Text)>,
    pub checkout: CheckoutSpec,
    pub steps: Vec<StepSpec>,
    /// Steps that run whatever happened (`after_script`).
    pub after: Vec<StepSpec>,
    pub artifacts: Option<ArtifactsSpec>,
    pub caches: Vec<CacheSpec>,
    /// GitLab's `coverage: '/regex/'`, read from the job's log.
    pub coverage: Option<String>,
    /// `outputs:`: values the jobs that need it read
    /// (`needs.<job>.outputs.NAME`), evaluated once its steps ended.
    pub outputs: Vec<(String, Text)>,
    /// `environment:`: the job deploys to it (GitLab's fields).
    pub environment: Option<EnvironmentSpec>,
    /// `id-tokens:`: OIDC tokens the server signs for the job, by variable
    /// name, each with its audiences.
    pub id_tokens: Vec<(String, Vec<String>)>,
    /// `secrets:`: read from the secret storage when the job starts.
    pub secrets: Vec<SecretSpec>,
    /// `pages:`: the folder of its artifacts served as the project's site.
    pub pages: Option<String>,
    /// `release:`: the release the server makes once the job passed.
    pub release: Option<ReleaseSpec>,
    /// `concurrency:`: one job of the group runs at a time.
    pub concurrency: Option<Concurrency>,
    /// `manual-confirmation:`: what a manual job asks before it runs.
    pub manual_confirmation: Option<String>,
}

/// GitLab's `release:`, in kebab-case; its values decided when the
/// pipeline is created.
#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseSpec {
    pub tag_name: Text,
    pub tag_message: Option<Text>,
    pub name: Option<Text>,
    pub description: Option<Text>,
    /// Where a new tag points (the pipeline's commit by default).
    pub git_ref: Option<Text>,
    pub released_at: Option<Text>,
    pub links: Vec<ReleaseLinkSpec>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseLinkSpec {
    pub name: Text,
    pub url: Text,
    pub filepath: Option<Text>,
    pub link_type: Option<String>,
}

/// A secret of the secret storage a job gets as a masked variable.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SecretSpec {
    /// The variable, `secrets.NAME`.
    pub name: String,
    /// The mount and the path in it.
    pub path: String,
    pub field: String,
    /// The role the job signs in with; none: the instance's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// GitLab's `environment:`, in kebab-case.
#[derive(Debug, Clone, PartialEq)]
pub struct EnvironmentSpec {
    pub pos: Pos,
    pub name: Text,
    pub url: Option<Text>,
    /// `start` (default), `prepare`, `stop`, `verify` or `access`.
    pub action: String,
    /// The job (its key) that stops the environment.
    pub on_stop: Option<String>,
    /// As written (`1 week`), checked.
    pub auto_stop_in: Option<String>,
    /// `production`, `staging`, `testing`, `development` or `other`.
    pub deployment_tier: Option<String>,
}

/// When a job's artifacts are uploaded or its cache saved, by how it went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnOutcome {
    #[default]
    Success,
    Failure,
    Always,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArtifactsSpec {
    pub pos: Pos,
    pub paths: Vec<Text>,
    pub exclude: Vec<Text>,
    pub when: OnOutcome,
    /// As written (`30 days`, `never`), checked.
    pub expire_in: Option<String>,
    /// (the server's artifact type, paths)
    pub reports: Vec<(String, Vec<Text>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CacheSpec {
    pub pos: Pos,
    pub path: String,
    pub key: CacheKey,
    pub paths: Vec<Text>,
    pub exclude: Vec<Text>,
    /// Restoring: prefixes of older keys to take when `key` has none.
    pub fallback_keys: Vec<Text>,
    pub policy: CachePolicy,
    pub when: OnOutcome,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CacheKey {
    Text(Text),
    /// Changes when any of these files changes at the commit: the server
    /// hashes them, after `prefix`. Paths or patterns (`**/Cargo.lock`, and
    /// `!` to leave some out), as `hashFiles` takes them.
    Files {
        files: Vec<String>,
        prefix: Option<Text>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CachePolicy {
    #[default]
    PullPush,
    Pull,
    Push,
}

impl CachePolicy {
    pub fn pulls(self) -> bool {
        self != CachePolicy::Push
    }

    pub fn pushes(self) -> bool {
        self != CachePolicy::Pull
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobWhen {
    #[default]
    OnSuccess,
    OnFailure,
    Always,
    Manual,
    Delayed {
        secs: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllowFailure {
    #[default]
    No,
    Yes,
    /// Only these exit codes are allowed to fail.
    ExitCodes(Vec<i32>),
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Retry {
    /// 0 to 2.
    pub max: u8,
    /// Failure reasons (the protocol's names) or `always`; empty: always
    /// (unless `exit_codes` says which).
    pub when: Vec<String>,
    /// Exit codes of the failed script that are retried (GitLab's `retry:exit_codes`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exit_codes: Vec<i32>,
}

pub const RETRY_REASONS: &[&str] = &[
    "always",
    "script_failure",
    "runner_system_failure",
    "job_execution_timeout",
    "image_pull_failure",
    "service_unhealthy",
    "runner_interrupted",
    "unknown_failure",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Matrix {
    pub pos: Pos,
    /// Axis name and its values, in file order.
    pub axes: Vec<(String, Vec<String>)>,
    pub include: Vec<Vec<(String, String)>>,
    pub exclude: Vec<Vec<(String, String)>>,
    /// One job of it that fails cancels the others (off unless asked for).
    pub fail_fast: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageSpec {
    pub name: Text,
    pub entrypoint: Option<Vec<String>>,
    pub pull_policy: Option<PullPolicy>,
    /// `linux/arm64`, one of [`PLATFORMS`] once rendered.
    pub platform: Option<Text>,
}

/// What `platform:` takes, as registries name them.
pub const PLATFORMS: [&str; 10] = [
    "linux/amd64",
    "linux/arm64",
    "linux/386",
    "linux/arm/v7",
    "linux/arm/v6",
    "linux/riscv64",
    "linux/ppc64le",
    "linux/s390x",
    "linux/loong64",
    "linux/mips64le",
];

pub fn check_platform(p: &str) -> Result<(), String> {
    if PLATFORMS.contains(&p) { Ok(()) } else { Err(format!("`{p}` is not a platform: {}", PLATFORMS.join(", "))) }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServiceSpec {
    /// The key in `services:`: the host name the job reaches it by.
    pub alias: String,
    pub image: ImageSpec,
    pub env: Vec<(String, Text)>,
    pub command: Option<Vec<String>>,
    pub health: Option<HealthCheck>,
}

/// Defaults for a service's [`HealthCheck`] when the workflow leaves them out.
pub const HEALTH_DEFAULT_INTERVAL_MS: u64 = 2_000;
pub const HEALTH_DEFAULT_TIMEOUT_MS: u64 = 5_000;
pub const HEALTH_DEFAULT_RETRIES: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckoutSpec {
    pub enabled: bool,
    /// None: the whole history.
    pub depth: Option<u32>,
    /// The Git LFS files too.
    pub lfs: bool,
    pub submodules: Option<forgust_runner_protocol::job::Submodules>,
}

impl Default for CheckoutSpec {
    fn default() -> Self {
        Self { enabled: true, depth: None, lfs: false, submodules: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepSpec {
    pub pos: Pos,
    pub path: String,
    pub id: Option<String>,
    pub name: Option<Text>,
    pub kind: StepSpecKind,
    pub condition: Option<Condition>,
    pub env: Vec<(String, Text)>,
    pub working_directory: Option<Text>,
    pub timeout_secs: Option<u64>,
    pub continue_on_error: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StepSpecKind {
    Run { script: Text, shell: Option<Shell> },
    Uses { action: ActionRef, reference: String, with: Vec<(String, Text)> },
}
