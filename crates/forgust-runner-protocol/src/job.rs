//! The resolved job a runner receives. The server has already
//! evaluated triggers, `if:`, `needs`, expressions known at creation and
//! variables; the runner only runs what's here.
//!
//! `image:`, `services:` with `health:`, and steps: checkout, `run:`, and the
//! transfer steps (cache and artifacts). For a transfer step the agent does
//! the file side (packing or unpacking the workspace's files, as the steps'
//! user) and the runner the rest (storage and the network).

use serde::{Deserialize, Serialize};

/// A job's id: the server's `ci_builds.id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(pub i64);

impl std::fmt::Display for JobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: JobId,
    /// Display name, e.g. `test (linux)`.
    pub name: String,
    pub pipeline_id: i64,
    pub project: ProjectRef,
    /// The job token: git, registry and API access for this job only.
    /// Masked in the log like masked variables.
    pub token: String,
    /// The runner stops the job after this long.
    pub timeout_secs: u64,
    pub image: Image,
    #[serde(default)]
    pub services: Vec<Service>,
    /// Environment of every step, in order (later entries win).
    #[serde(default)]
    pub env: Vec<EnvVar>,
    /// The workflow's and job's variables with runtime expressions
    /// (`secrets`, `env`…): the agent evaluates them once, before the first
    /// step, and puts them over `env`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_env: Vec<StepVar>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRef {
    pub id: i64,
    /// `group/project`
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    /// Reference, pinned by the server when it can: `rust:1.99@sha256:…`.
    pub name: String,
    /// Replaces the image's entrypoint (`[]` clears it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,
    /// Registry credentials for this pull, if the image is private.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials: Option<RegistryCredentials>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryCredentials {
    pub registry: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for RegistryCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryCredentials").field("registry", &self.registry).field("username", &self.username).finish_non_exhaustive()
    }
}

/// A service container, reachable from the job by its aliases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    /// The key in the workflow's `services:` map; also the first alias.
    pub name: String,
    pub image: Image,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub env: Vec<EnvVar>,
    /// Replaces the image's command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// Steps start only once this check passes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<HealthCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheck {
    /// Run inside the service container; healthy when it exits 0.
    pub command: Vec<String>,
    pub interval_ms: u64,
    pub timeout_ms: u64,
    /// Failed checks before the job fails (`service_unhealthy`).
    pub retries: u32,
    /// Failures during this first period don't count.
    #[serde(default)]
    pub start_period_ms: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVar {
    pub name: String,
    pub value: String,
    /// Replaced by `[MASKED]` wherever it appears in the log.
    #[serde(default)]
    pub masked: bool,
    /// A file variable: the agent writes `value` to a file of its own and
    /// sets the variable to that file's path (as gitlab-runner does).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub file: bool,
}

impl std::fmt::Debug for EnvVar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("EnvVar");
        d.field("name", &self.name);
        if self.file {
            d.field("file", &true);
        }
        if self.masked {
            d.field("value", &"[MASKED]");
        } else {
            d.field("value", &self.value);
        }
        d.finish()
    }
}

/// A text the agent finishes while the job runs: the server fills in what it
/// knows when the pipeline is created and leaves the runtime `${{ }}`
/// expressions (`steps`, `env`, `secrets`, `job`, `runner`) as their source.
/// A value that came from a variable is always `Text`, never `Expr`, so it
/// is never evaluated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Text {
    Plain(String),
    Parts(Vec<Piece>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Piece {
    Text(String),
    /// An expression's source, without `${{ }}`.
    Expr(String),
}

impl Text {
    /// Plain when there is no expression left.
    pub fn from_pieces(pieces: Vec<Piece>) -> Self {
        let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
        for p in pieces {
            match (out.last_mut(), p) {
                (Some(Piece::Text(a)), Piece::Text(b)) => a.push_str(&b),
                (_, p) => out.push(p),
            }
        }
        match out.as_mut_slice() {
            [] => Text::Plain(String::new()),
            [Piece::Text(t)] => Text::Plain(std::mem::take(t)),
            _ => Text::Parts(out),
        }
    }

    /// The text when it has no expression.
    pub fn as_plain(&self) -> Option<&str> {
        match self {
            Text::Plain(s) => Some(s),
            Text::Parts(_) => None,
        }
    }
}

/// As written: an expression shows as `${{ src }}`.
impl std::fmt::Display for Piece {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Piece::Text(s) => f.write_str(s),
            Piece::Expr(src) => write!(f, "${{{{ {src} }}}}"),
        }
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Text::Plain(s) => f.write_str(s),
            Text::Parts(parts) => parts.iter().try_for_each(|p| p.fmt(f)),
        }
    }
}

impl From<String> for Text {
    fn from(s: String) -> Self {
        Text::Plain(s)
    }
}

impl From<&str> for Text {
    fn from(s: &str) -> Self {
        Text::Plain(s.to_owned())
    }
}

/// A variable whose value the agent finishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepVar {
    pub name: String,
    pub value: Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// Unique in the job: the workflow's `id:`, or one the server made up.
    pub id: String,
    /// Shown as the log section title.
    pub name: String,
    #[serde(flatten)]
    pub kind: StepKind,
    #[serde(default)]
    pub env: Vec<StepVar>,
    /// Relative to the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// When the step runs, given how the earlier steps went.
    #[serde(default)]
    pub when: When,
    /// An `if:` the agent evaluates (its source, without `${{ }}`). Without
    /// a status function in it, it runs only when `when` allows it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// A failure of this step doesn't fail the job.
    #[serde(default)]
    pub continue_on_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepKind {
    /// Fetch the commit into the workspace.
    Checkout(Checkout),
    /// A `run:` script.
    Run { script: Text, shell: Shell },
    /// Unpack the cache `key` into the workspace, if there is one (a miss
    /// is not a failure).
    RestoreCache(Cache),
    /// Pack `paths` and keep them as the cache `key`.
    SaveCache(Cache),
    /// Unpack the artifacts of earlier jobs of the pipeline.
    DownloadArtifacts { from: Vec<ArtifactSource> },
    /// Pack and upload the job's artifacts and reports.
    UploadArtifacts(Artifacts),
}

impl StepKind {
    /// Which way a transfer step moves files; None for other steps.
    pub fn transfer(&self) -> Option<Transfer> {
        match self {
            StepKind::RestoreCache(_) | StepKind::DownloadArtifacts { .. } => Some(Transfer::In),
            StepKind::SaveCache(_) | StepKind::UploadArtifacts(_) => Some(Transfer::Out),
            StepKind::Checkout(_) | StepKind::Run { .. } => None,
        }
    }
}

/// Which way a transfer step's files go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    /// Into the workspace: the runner sends a tar, the agent unpacks it.
    In,
    /// Out of it: the agent sends a tar of the step's paths.
    Out,
}

/// Paths in the workspace, as globs (`*`, `?`, `**`); a directory matches
/// everything under it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Paths {
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cache {
    /// Unique in the project. The server adds whether the ref is
    /// protected, so the two kinds of ref never share a cache.
    pub key: String,
    pub files: Paths,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactSource {
    /// The job's id; 0 until the server fills it in.
    #[serde(default)]
    pub id: i64,
    /// Its name in the pipeline.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Artifacts {
    /// Kept as the job's archive (a zip), to browse and download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<Paths>,
    /// Read by the server: JUnit results, coverage, dotenv variables, a SCIP
    /// index for code navigation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reports: Vec<Report>,
    /// How long the server keeps them (`30 days`, `never`); its default otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_in: Option<String>,
}

/// The reports a workflow job may upload, each once: its key under
/// `artifacts.reports`, the server's artifact type, and the name the runner
/// uploads it under (gzipped). The parser, the runner and the server all read this.
pub const WORKFLOW_REPORTS: &[(&str, &str, &str)] = &[
    ("junit", "junit", "junit.xml.gz"),
    ("coverage", "coverage_report", "coverage.xml.gz"),
    ("dotenv", "dotenv", ".env.gz"),
    ("scip", "scip", "index.scip.gz"),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The server's artifact type: `junit`, `coverage_report` (Cobertura or
    /// JaCoCo), `dotenv`, `scip`.
    #[serde(rename = "type")]
    pub file_type: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// HTTP clone URL; the runner authenticates with the job token.
    pub url: String,
    /// The commit to check out.
    pub sha: String,
    /// The ref the pipeline is for, e.g. `refs/heads/main`.
    pub git_ref: String,
    /// Shallow fetch depth; `None` for the full history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
}

/// How a `run:` script is started (`sh -e` by default).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shell {
    #[default]
    Sh,
    Bash,
    Pwsh,
    Python,
    /// A command line where `{0}` is replaced by the script's path.
    Custom(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// Only if every earlier step succeeded (or was allowed to fail).
    #[default]
    Success,
    /// Only if an earlier step failed.
    Failure,
    /// Whatever happened, cancel included.
    Always,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Job {
        Job {
            id: JobId(12),
            name: "test".into(),
            pipeline_id: 3,
            project: ProjectRef { id: 1, path: "acme/app".into() },
            token: "fgjt-secret".into(),
            timeout_secs: 3600,
            image: Image { name: "rust:1.99".into(), entrypoint: None, credentials: None },
            services: vec![Service {
                name: "postgres".into(),
                image: Image { name: "postgres:17".into(), entrypoint: None, credentials: None },
                aliases: vec!["db".into()],
                env: vec![EnvVar { name: "POSTGRES_PASSWORD".into(), value: "pw".into(), masked: false, file: false }],
                command: None,
                health: Some(HealthCheck {
                    command: vec!["pg_isready".into()],
                    interval_ms: 1000,
                    timeout_ms: 5000,
                    retries: 30,
                    start_period_ms: 0,
                }),
            }],
            env: vec![],
            runtime_env: vec![],
            steps: vec![
                Step {
                    id: "checkout".into(),
                    name: "Checkout".into(),
                    kind: StepKind::Checkout(Checkout {
                        url: "https://forge.example/acme/app.git".into(),
                        sha: "abc".into(),
                        git_ref: "refs/heads/main".into(),
                        depth: Some(20),
                    }),
                    env: vec![],
                    working_directory: None,
                    timeout_secs: None,
                    when: When::Success,
                    condition: None,
                    continue_on_error: false,
                },
                Step {
                    id: "test".into(),
                    name: "cargo test".into(),
                    kind: StepKind::Run {
                        script: Text::Parts(vec![Piece::Text("cargo test --features ".into()), Piece::Expr("steps.a.outputs.f".into())]),
                        shell: Shell::Sh,
                    },
                    env: vec![StepVar { name: "TOKEN".into(), value: Text::Parts(vec![Piece::Expr("secrets.TOKEN".into())]) }],
                    working_directory: None,
                    timeout_secs: None,
                    when: When::Success,
                    condition: Some("steps.a.outputs.f != ''".into()),
                    continue_on_error: false,
                },
            ],
        }
    }

    #[test]
    fn round_trip() {
        let j = sample();
        let s = serde_json::to_string(&j).unwrap();
        assert_eq!(serde_json::from_str::<Job>(&s).unwrap(), j);
    }

    #[test]
    fn step_kind_is_flat_and_defaults_apply() {
        let s: Step =
            serde_json::from_str(r#"{"id":"a","name":"A","kind":"run","script":"echo hi","shell":"bash","future_field":1}"#).unwrap();
        assert_eq!(s.kind, StepKind::Run { script: "echo hi".into(), shell: Shell::Bash });
        assert_eq!((s.when, s.condition, s.continue_on_error), (When::Success, None, false));
        // a step's variables from before runtime expressions still read
        let s: Step = serde_json::from_str(
            r#"{"id":"a","name":"A","kind":"run","script":"x","shell":"sh","env":[{"name":"K","value":"v","masked":false}]}"#,
        )
        .unwrap();
        assert_eq!(s.env, vec![StepVar { name: "K".into(), value: "v".into() }]);
        let c: Shell = serde_json::from_str(r#"{"custom":"node {0}"}"#).unwrap();
        assert_eq!(c, Shell::Custom("node {0}".into()));
    }

    #[test]
    fn texts_are_plain_without_expressions() {
        let t = Text::from_pieces(vec![Piece::Text("a".into()), Piece::Text("b".into())]);
        assert_eq!(t, Text::Plain("ab".into()));
        assert_eq!(serde_json::to_string(&t).unwrap(), r#""ab""#);
        let t = Text::from_pieces(vec![Piece::Text("a ".into()), Piece::Expr("env.X".into())]);
        assert_eq!(serde_json::to_string(&t).unwrap(), r#"[{"text":"a "},{"expr":"env.X"}]"#);
        assert_eq!(t.to_string(), "a ${{ env.X }}");
        assert_eq!(Text::from_pieces(vec![]), Text::Plain(String::new()));
    }

    #[test]
    fn secrets_stay_out_of_debug() {
        let v = EnvVar { name: "K".into(), value: "s3cret".into(), masked: true, file: false };
        assert!(!format!("{v:?}").contains("s3cret"));
        let c = RegistryCredentials { registry: "r".into(), username: "u".into(), password: "s3cret".into() };
        assert!(!format!("{c:?}").contains("s3cret"));
    }
}
