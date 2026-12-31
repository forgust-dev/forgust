//! From a workflow and an event to the jobs of one pipeline: inputs checked,
//! matrices expanded, `if:` decided, expressions known at creation filled
//! in, and each job turned into the steps a Forgust runner runs.
//!
//! Runtime expressions (`steps`, `env`, `secrets`, `job`, `runner`, the
//! status functions) are checked here and left for the step agent, as
//! source. What the runner can't run yet (container actions, job outputs)
//! is refused here with "not supported yet", rather than failing on the
//! runner. `actions/checkout`, `actions/cache` and the artifact actions
//! become the runner's own steps (`shims`).

use std::collections::BTreeMap;
use std::sync::Arc;

use forgust_runner_protocol::job::{self as proto, EnvVar, Piece, Shell, StepKind, StepVar, When};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Errors, Pos};
use crate::expr::{self, EvalError, Expr, Moment, Part, Scope, Val};
use crate::model::*;
use crate::shims::{self, JobShims};
use crate::trigger::{Event, GitRef};

/// Most jobs one matrix may expand into.
pub const MAX_MATRIX: usize = 256;
/// The most a workflow's planned jobs hold, all together: each job of a matrix has its own copy of
/// what the file says once, and expressions make long texts of short ones.
const MAX_PLAN: usize = 64 << 20;
/// A job's timeout when it sets none.
pub const DEFAULT_TIMEOUT_SECS: u64 = 3600;

/// The images of the usual GitHub labels, for a job that names none
/// ([`Context::runs_on_images`]), unless the instance says otherwise.
pub fn default_runs_on_images() -> BTreeMap<String, String> {
    [("ubuntu-latest", "buildpack-deps:noble"), ("ubuntu-24.04", "buildpack-deps:noble"), ("ubuntu-22.04", "buildpack-deps:jammy")]
        .map(|(label, image)| (label.to_owned(), image.to_owned()))
        .into()
}

/// What the pipeline is for.
#[derive(Debug, Clone)]
pub struct Context {
    pub event: Event,
    pub git_ref: GitRef,
    pub sha: String,
    /// `group/project`
    pub repository: String,
    pub server_url: String,
    /// What the checkout clones (the runner adds the job token).
    pub clone_url: String,
    /// Who started the pipeline.
    pub actor: String,
    /// Unmasked CI variables (`vars.X`).
    pub vars: IndexMap<String, String>,
    /// CI variables whose values are only read when a job starts (from
    /// the secret storage): naming one in `vars.X` is an error, not an empty value.
    pub unread_vars: std::collections::BTreeSet<String>,
    /// For a manual run: the inputs given.
    pub inputs: IndexMap<String, String>,
    /// For a merge request: its target and source branches.
    pub base_ref: Option<String>,
    pub head_ref: Option<String>,
    /// `runs-on` labels the instance maps to an image (`ci.runs_on_images`),
    /// e.g. `ubuntu-latest`: the image of a job that names none. They are
    /// aliases, never runner tags.
    pub runs_on_images: BTreeMap<String, String>,
    /// The commit's files, listed when a job has `exists:`; or why they can't be.
    pub files: Result<Arc<[String]>, String>,
}

impl Context {
    /// Its `github` context.
    pub fn github(&self) -> GitHub<'_> {
        GitHub {
            event_name: self.event.name(),
            git_ref: &self.git_ref,
            sha: &self.sha,
            repository: &self.repository,
            server_url: &self.server_url,
            actor: &self.actor,
            base_ref: self.base_ref.as_deref(),
            head_ref: self.head_ref.as_deref(),
        }
    }
}

/// What a pipeline's `github` context holds from its creation on: what a
/// workflow reads as `${{ github.NAME }}`, and what the server gives each
/// of its jobs as `GITHUB_<NAME>` (with what only a job has: its run, its
/// attempt…).
pub struct GitHub<'a> {
    /// [`Event::name`].
    pub event_name: &'a str,
    pub git_ref: &'a GitRef,
    pub sha: &'a str,
    pub repository: &'a str,
    pub server_url: &'a str,
    pub actor: &'a str,
    pub base_ref: Option<&'a str>,
    pub head_ref: Option<&'a str>,
}

impl GitHub<'_> {
    /// Its fields, by name.
    pub fn fields(&self) -> [(&'static str, String); 12] {
        let r = self.git_ref;
        [
            ("ref", r.full()),
            ("ref_name", r.short().to_owned()),
            ("ref_type", (if matches!(r, GitRef::Tag(_)) { "tag" } else { "branch" }).to_owned()),
            ("sha", self.sha.to_owned()),
            ("event_name", self.event_name.to_owned()),
            ("repository", self.repository.to_owned()),
            ("repository_owner", self.repository.rsplit_once('/').map_or("", |(o, _)| o).to_owned()),
            ("server_url", self.server_url.to_owned()),
            ("actor", self.actor.to_owned()),
            ("triggering_actor", self.actor.to_owned()),
            ("base_ref", self.base_ref.unwrap_or_default().to_owned()),
            ("head_ref", self.head_ref.unwrap_or_default().to_owned()),
        ]
    }

    /// One field; None for one it doesn't hold.
    pub fn get(&self, name: &str) -> Option<String> {
        self.fields().into_iter().find(|(k, _)| *k == name).map(|(_, v)| v)
    }
}

/// One job of the pipeline, ready to be stored and, later, sent to a runner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedJob {
    /// The key in `jobs:`.
    pub key: String,
    /// Unique in the pipeline: `name:`, or the key with the matrix values,
    /// e.g. `build (x86_64, musl)`.
    pub name: String,
    pub matrix: Vec<(String, String)>,
    /// Names of the planned jobs this one waits for.
    pub needs: Vec<String>,
    pub when: JobWhen,
    pub allow_failure: AllowFailure,
    pub retry: Retry,
    pub timeout_secs: u64,
    /// A runner must have all these tags.
    pub runs_on: Vec<String>,
    /// None: the job runs on a host runner's shell executor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<proto::Image>,
    pub services: Vec<proto::Service>,
    pub env: Vec<EnvVar>,
    /// Variables of `env` with runtime expressions, for the step agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_env: Vec<StepVar>,
    pub steps: Vec<proto::Step>,
    /// Cache keys made from files at the commit, which the server hashes:
    /// (the step's id, the files). The step's key is the prefix until then.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cache_files: Vec<(String, Vec<String>)>,
    /// GitLab's `coverage: '/regex/'`: the server reads the log with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<String>,
    /// `outputs:`, for the agent to evaluate once the steps ended.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<StepVar>,
    /// Where it deploys, its name and URL decided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<PlannedEnvironment>,
    /// OIDC tokens to sign for it: (variable, audiences).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub id_tokens: Vec<(String, Vec<String>)>,
    /// What it reads from the secret storage when it starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<crate::model::SecretSpec>,
    /// The folder of its artifacts served as the project's site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<String>,
    /// The release made once it passed, its values decided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<PlannedRelease>,
    /// Its `concurrency` group: one job of the group runs at a time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_group: Option<String>,
    /// Once ready, it cancels the group's jobs of older pipelines.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancel_in_progress: bool,
    /// The jobs (names) it needs whose artifacts it takes, reports included:
    /// their dotenv reports are its variables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts_from: Vec<String>,
    /// What it asks before it runs (a manual job).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_confirmation: Option<String>,
    /// A matrix job's place among its job's: (1-based index, count), GitLab's
    /// `CI_NODE_INDEX` and `CI_NODE_TOTAL`, which sharding scripts read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<(u32, u32)>,
    /// `matrix: { fail-fast: true }`: when it fails, the other jobs of its
    /// matrix (those of its `key`) are canceled.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fail_fast: bool,
}

/// A job's release (GitLab's fields).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedRelease {
    pub tag_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<PlannedReleaseLink>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedReleaseLink {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filepath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_type: Option<String>,
}

/// A job's environment, as the server's deployments take it (GitLab's fields).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PlannedEnvironment {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub action: String,
    /// The name of the job that stops it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_stop: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_stop_in: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_tier: Option<String>,
}

impl PlannedJob {
    /// The job a runner receives, once the server has given it an id and a token.
    pub fn into_job(self, id: proto::JobId, pipeline_id: i64, project: proto::ProjectRef, token: String) -> proto::Job {
        proto::Job {
            id,
            name: self.name,
            pipeline_id,
            project,
            token,
            timeout_secs: self.timeout_secs,
            image: self.image,
            services: self.services,
            env: self.env,
            runtime_env: self.runtime_env,
            steps: self.steps,
            outputs: self.outputs,
            // the server adds them
            registry_credentials: vec![],
            own_registry: None,
            action_sources: vec![],
            needs: Default::default(),
        }
    }
}

/// The values of the inputs: those given, checked, then the defaults. Like
/// GitHub's `workflow_dispatch` inputs, they are the manual run's only: for
/// any other event, the declared inputs are empty (no default, nothing
/// required).
pub fn resolve_inputs(wf: &Workflow, given: &IndexMap<String, String>, manual: bool) -> Result<IndexMap<String, String>, String> {
    let declared = wf.on.manual.as_ref().map(|m| &m.inputs);
    let mut out = IndexMap::new();
    for (name, value) in given {
        let Some(input) = declared.and_then(|d| d.get(name)) else {
            return Err(format!("the workflow has no input `{name}`"));
        };
        input.check(value).map_err(|e| format!("input `{name}`: {e}"))?;
        out.insert(name.clone(), value.clone());
    }
    for (name, input) in declared.into_iter().flatten() {
        if out.contains_key(name) {
            continue;
        }
        match &input.default {
            Some(d) if manual => out.insert(name.clone(), d.clone()),
            None if manual && input.required => return Err(format!("input `{name}` is required")),
            _ => out.insert(name.clone(), String::new()),
        };
    }
    Ok(out)
}

/// Expand a matrix, with GitHub's `include` and `exclude` rules.
pub fn expand(m: &Matrix) -> Result<Vec<Vec<(String, String)>>, String> {
    let mut combos: Vec<Vec<(String, String)>> = if m.axes.is_empty() { vec![] } else { vec![vec![]] };
    for (axis, values) in &m.axes {
        let mut next = Vec::with_capacity(combos.len() * values.len());
        for c in &combos {
            for v in values {
                let mut c = c.clone();
                c.push((axis.clone(), v.clone()));
                next.push(c);
            }
            if next.len() > MAX_MATRIX {
                return Err(format!("the matrix expands into more than {MAX_MATRIX} jobs"));
            }
        }
        combos = next;
    }
    let get = |c: &[(String, String)], k: &str| c.iter().find(|(ck, _)| ck == k).map(|(_, v)| v.clone());
    combos.retain(|c| !m.exclude.iter().any(|ex| ex.iter().all(|(k, v)| get(c, k).as_ref() == Some(v))));
    let original = combos.len();
    let is_axis = |k: &str| m.axes.iter().any(|(a, _)| a == k);
    for inc in &m.include {
        let mut applied = false;
        for c in combos.iter_mut().take(original) {
            // applies when it changes none of the combination's axis values
            if inc.iter().filter(|(k, _)| is_axis(k)).all(|(k, v)| get(c, k).as_ref() == Some(v)) {
                for (k, v) in inc {
                    match c.iter_mut().find(|(ck, _)| ck == k) {
                        Some(slot) => slot.1 = v.clone(),
                        None => c.push((k.clone(), v.clone())),
                    }
                }
                applied = true;
            }
        }
        if !applied {
            combos.push(inc.clone());
        }
    }
    if combos.len() > MAX_MATRIX {
        return Err(format!("the matrix expands into more than {MAX_MATRIX} jobs"));
    }
    Ok(combos)
}

struct PlanScope<'a> {
    ctx: &'a Context,
    inputs: &'a IndexMap<String, String>,
    /// None: not a matrix job.
    matrix: Option<&'a [(String, String)]>,
}

impl Scope for PlanScope<'_> {
    fn get(&self, path: &[String]) -> Result<Val, EvalError> {
        let name = path.join(".");
        let invalid = |m: String| Err(EvalError::Invalid(m));
        let leaf = |v: String| -> Result<Val, EvalError> {
            if path.len() > 2 || (path.len() == 2 && ["ref", "sha", "event"].contains(&path[0].as_str())) {
                return invalid(format!("`{name}` goes too deep"));
            }
            Ok(Val::Str(v))
        };
        let ctx = self.ctx;
        match (path[0].as_str(), path.get(1).map(String::as_str)) {
            ("ref", None) => leaf(ctx.git_ref.short().to_owned()),
            ("sha", None) => leaf(ctx.sha.clone()),
            ("event", None) => leaf(ctx.event.name().to_owned()),
            ("vars", Some(k)) if ctx.unread_vars.contains(k) => {
                invalid(format!("`{name}` is read from the secret storage when a job starts: use `secrets.{k}` in its steps"))
            }
            ("vars", Some(k)) => leaf(ctx.vars.get(k).cloned().unwrap_or_default()),
            ("inputs", Some(k)) => match self.inputs.get(k) {
                Some(v) => leaf(v.clone()),
                None => invalid(format!("`{name}`: the workflow has no manual input `{k}`")),
            },
            ("matrix", Some(k)) => match self.matrix {
                None => invalid(format!("`{name}`: this job has no matrix")),
                Some(m) => match m.iter().find(|(mk, _)| mk == k) {
                    Some((_, v)) => leaf(v.clone()),
                    None => invalid(format!("`{name}`: no `{k}` in this job's matrix")),
                },
            },
            ("github", Some(k)) => match ctx.github().get(k) {
                Some(v) => leaf(v),
                None => Err(EvalError::Unsupported(format!("`{name}` (this part of the `github` context isn't filled yet)"))),
            },
            (ctx_name, None) => invalid(format!("`{ctx_name}` alone has no value: write `{ctx_name}.NAME`")),
            _ => invalid(format!("unknown `{name}`")),
        }
    }
}

pub(crate) struct Planner<'a> {
    pub(crate) wf: &'a Workflow,
    pub(crate) ctx: &'a Context,
    pub(crate) inputs: IndexMap<String, String>,
    pub(crate) errs: Vec<Error>,
    /// The jobs the job being planned needs, each with the outputs it
    /// declares: what its `needs.<job>` may read.
    pub(crate) needs: Vec<(String, Vec<String>)>,
    /// Bytes planned so far. Past [`MAX_PLAN`] (an error, kept once) nothing more is.
    pub(crate) size: usize,
}

impl Planner<'_> {
    fn fail(&mut self, e: EvalError, pos: Pos, path: &str) {
        self.errs.push(match e {
            EvalError::Invalid(m) => Error::invalid(pos, path, m),
            EvalError::Unsupported(m) => Error::unsupported(pos, path, m),
        });
    }

    /// `bytes` more are planned.
    fn grow(&mut self, bytes: usize) -> Result<(), EvalError> {
        self.size = self.size.saturating_add(bytes);
        match self.full() {
            true => Err(EvalError::Invalid(format!("the workflow's jobs take more than {} MiB", MAX_PLAN >> 20))),
            false => Ok(()),
        }
    }

    fn full(&self) -> bool {
        self.size > MAX_PLAN
    }

    fn scope<'s>(&'s self, matrix: Option<&'s [(String, String)]>) -> PlanScope<'s> {
        PlanScope { ctx: self.ctx, inputs: &self.inputs, matrix }
    }

    /// A text with the expressions known now filled in; one only known
    /// while the job runs is refused.
    pub(crate) fn render(&mut self, t: &Text, matrix: Option<&[(String, String)]>) -> Option<String> {
        match self.runtime_text(t, matrix, Reads::Nothing)? {
            proto::Text::Plain(s) => Some(s),
            // runtime_text refused them
            proto::Text::Parts(_) => None,
        }
    }

    /// [`Self::render`] of a text that may be absent: None when it can't be
    /// rendered (the error is kept), `Some(None)` when there is none.
    fn render_opt(&mut self, t: Option<&Text>, matrix: Option<&[(String, String)]>) -> Option<Option<String>> {
        match t {
            Some(t) => self.render(t, matrix).map(Some),
            None => Some(None),
        }
    }

    /// A text for the step agent: what is known now filled in, runtime
    /// expressions checked (against what `reads` allows) and kept as source.
    fn runtime_text(&mut self, t: &Text, matrix: Option<&[(String, String)]>, reads: Reads) -> Option<proto::Text> {
        if self.full() {
            return None;
        }
        let needs = self.needs.clone();
        let filled = expr::template(&t.value).map_err(EvalError::Invalid).and_then(|parts| {
            parts
                .into_iter()
                .map(|p| {
                    let piece = match p {
                        Part::Text(s) => Piece::Text(s),
                        Part::Expr { src, expr } => match (expr.moment().map_err(EvalError::Invalid)?, reads) {
                            (Moment::Runtime, Reads::Nothing) => {
                                return Err(EvalError::Invalid(format!(
                                    "`{}` is only known while the job runs, and this value is decided when the pipeline is created",
                                    expr.runtime_part().unwrap_or(src)
                                )));
                            }
                            (Moment::Runtime, Reads::Job) => check_runtime(&expr, None, false, &needs).map(|()| Piece::Expr(src))?,
                            (Moment::Runtime, Reads::Steps(ids)) => {
                                check_runtime(&expr, Some(ids), false, &needs).map(|()| Piece::Expr(src))?
                            }
                            _ => Piece::Text(expr::eval(&expr, &self.scope(matrix))?.to_string()),
                        },
                    };
                    let (Piece::Text(s) | Piece::Expr(s)) = &piece;
                    self.grow(s.len())?;
                    Ok(piece)
                })
                .collect::<Result<Vec<_>, _>>()
        });
        match filled {
            Ok(pieces) => Some(proto::Text::from_pieces(pieces)),
            Err(e) => {
                self.fail(e, t.pos, &t.path);
                None
            }
        }
    }

    fn step_env(&mut self, vars: &[(String, Text)], matrix: Option<&[(String, String)]>, steps: &[String]) -> Vec<StepVar> {
        vars.iter()
            .filter_map(|(k, t)| self.runtime_text(t, matrix, Reads::Steps(steps)).map(|value| StepVar { name: k.clone(), value }))
            .collect()
    }

    fn env(&mut self, vars: &[(String, Text)], matrix: Option<&[(String, String)]>) -> Vec<EnvVar> {
        vars.iter()
            .filter_map(|(k, t)| self.render(t, matrix).map(|value| EnvVar { name: k.clone(), value, masked: false, file: false }))
            .collect()
    }

    /// An `if:`: decided now, a lone status call, or (a step's, `steps`
    /// being the ids of the earlier ones) left for the step agent.
    /// Whether the workflow's `if:` lets it make a pipeline; None: it can't be told (an error).
    fn runs(&mut self) -> Option<bool> {
        let wf = self.wf;
        let Some(c) = &wf.condition else { return Some(true) };
        // the parser lets through only what is known now
        self.condition(c, None, None).map(|c| !matches!(c, Cond::Decided(false)))
    }

    fn condition(&mut self, c: &Condition, matrix: Option<&[(String, String)]>, steps: Option<&[String]>) -> Option<Cond> {
        let decided = match (c.expr.as_status(), c.expr.moment()) {
            (Some("success"), _) => Ok(Cond::Status(When::Success)),
            (Some("failure"), _) => Ok(Cond::Status(When::Failure)),
            (Some("always"), _) => Ok(Cond::Status(When::Always)),
            (_, Err(e)) => Err(EvalError::Invalid(e)),
            (_, Ok(Moment::Runtime)) => match steps {
                Some(_) => check_runtime(&c.expr, steps, true, &self.needs).map(|()| Cond::Runtime(c.src.clone())),
                // a job's: the parser lets only the status calls through
                None => Err(EvalError::Unsupported(format!("`{}` in a job's `if:`", c.expr.runtime_part().unwrap_or_default()))),
            },
            (_, Ok(_)) => expr::eval(&c.expr, &self.scope(matrix)).map(|v| Cond::Decided(v.truthy())),
        };
        match decided {
            Ok(d) => Some(d),
            Err(e) => {
                self.fail(e, c.pos, &c.path);
                None
            }
        }
    }

    fn image(&mut self, spec: &ImageSpec, matrix: Option<&[(String, String)]>) -> Option<proto::Image> {
        let name = self.render(&spec.name, matrix)?;
        if name.trim().is_empty() {
            self.errs.push(Error::invalid(spec.name.pos, &spec.name.path, "the image name is empty"));
            return None;
        }
        let platform = match &spec.platform {
            None => None,
            Some(t) => {
                let p = self.render(t, matrix)?;
                if let Err(e) = check_platform(&p) {
                    self.errs.push(Error::invalid(t.pos, &t.path, e));
                    return None;
                }
                Some(p)
            }
        };
        Some(proto::Image { name, entrypoint: spec.entrypoint.clone(), credentials: None, pull_policy: spec.pull_policy, platform })
    }

    fn job(&mut self, job: &Job, combo: Option<&[(String, String)]>) -> Option<(PlannedJob, Option<When>, Shimmed)> {
        let wf = self.wf;
        self.needs = job
            .needs
            .iter()
            .map(|(k, _)| (k.clone(), wf.jobs.get(k).map(|j| j.outputs.iter().map(|(n, _)| n.clone()).collect()).unwrap_or_default()))
            .collect();
        let path = format!("jobs.{}", job.key);
        let mut status_when = None;
        if let Some(c) = &job.condition {
            match self.condition(c, combo, None)? {
                Cond::Decided(false) => return None,
                Cond::Decided(true) | Cond::Runtime(_) => {}
                Cond::Status(w) => status_when = Some(w),
            }
        }
        // a matrix job's name has its values, unless `name:` places them (GitHub's rule)
        let values = combo.filter(|c| !c.is_empty()).map(|c| c.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>().join(", "));
        let name = match (&job.name, values) {
            (Some(t), Some(values)) if !uses_matrix(&t.value) => format!("{} ({values})", self.render(t, combo)?),
            (Some(t), _) => self.render(t, combo)?,
            (None, Some(values)) => format!("{} ({values})", job.key),
            (None, None) => job.key.clone(),
        };
        let when = match status_when {
            Some(When::Always) => JobWhen::Always,
            Some(When::Failure) => JobWhen::OnFailure,
            _ => job.when,
        };

        let runs_on_src = if job.runs_on.is_empty() { &self.wf.defaults.runs_on } else { &job.runs_on };
        let mut labels = Vec::new();
        for t in runs_on_src {
            if let Some(tag) = self.render(t, combo) {
                let tag = tag.trim().to_owned();
                if !tag.is_empty() && !labels.contains(&tag) {
                    labels.push(tag);
                }
            }
        }
        // the alias that supplies the image is no runner tag; with `image:`,
        // every label stays one (a runner must carry it)
        let spec = job.image.as_ref().or(self.wf.defaults.image.as_ref());
        let alias = if spec.is_none() { labels.iter().position(|l| self.ctx.runs_on_images.contains_key(l)) } else { None };
        let alias = alias.map(|i| labels.remove(i));
        let runs_on = labels;
        // Some(None): no image, the job runs on a host runner's shell
        // executor, which has no services
        let image = match (spec, alias) {
            (Some(s), _) => self.image(s, combo).map(Some),
            (None, Some(alias)) => Some(Some(proto::Image::new(self.ctx.runs_on_images[&alias].clone()))),
            (None, None) if !job.services.is_empty() => {
                let known: Vec<&str> = self.ctx.runs_on_images.keys().map(String::as_str).collect();
                let label = match known.is_empty() {
                    true => String::new(),
                    false => format!(", or a `runs-on` label this instance maps to one (`{}`)", known.join("`, `")),
                };
                let msg =
                    format!("services need an image: set `image:`{label}. A job without one runs on a host runner, which has no services");
                self.errs.push(Error::invalid(job.pos, &path, msg));
                None
            }
            // its labels rendered empty (a matrix value it lacks): a job that
            // forgot its image, not one for any host runner
            (None, None) if runs_on.is_empty() => {
                self.errs.push(Error::invalid(job.pos, &path, "no image, and no `runs-on` tags of a host runner: set `image:`"));
                None
            }
            (None, None) => Some(None),
        };

        let mut services = Vec::new();
        for s in &job.services {
            let Some(image) = self.image(&s.image, combo) else { continue };
            services.push(proto::Service {
                name: s.alias.clone(),
                image,
                aliases: vec![s.alias.clone()],
                env: self.env(&s.env, combo),
                command: s.command.clone(),
                health: s.health.clone(),
            });
        }

        // the job's variables; those with runtime expressions for the agent
        let mut env: Vec<EnvVar> = Vec::new();
        let mut runtime_env: Vec<StepVar> = Vec::new();
        for (k, t) in self.wf.env.iter().chain(&job.env) {
            let Some(value) = self.runtime_text(t, combo, Reads::Job) else { continue };
            env.retain(|e| e.name != *k);
            runtime_env.retain(|e| e.name != *k);
            match value {
                proto::Text::Plain(value) => env.push(EnvVar { name: k.clone(), value, masked: false, file: false }),
                value => runtime_env.push(StepVar { name: k.clone(), value }),
            }
        }

        let environment = match &job.environment {
            None => None,
            Some(e) => {
                let name = self.render(&e.name, combo)?;
                if name.trim().is_empty() {
                    self.errs.push(Error::invalid(e.pos, &e.name.path, "the environment's name is empty"));
                    return None;
                }
                let url = self.render_opt(e.url.as_ref(), combo)?;
                Some(PlannedEnvironment {
                    name,
                    url,
                    action: e.action.clone(),
                    on_stop: e.on_stop.clone(),
                    auto_stop_in: e.auto_stop_in.clone(),
                    deployment_tier: e.deployment_tier.clone(),
                })
            }
        };
        let resource_group = self.render_opt(job.concurrency.as_ref().map(|c| &c.group), combo)?;
        if let Some(c) = &job.concurrency
            && resource_group.as_deref().is_some_and(|g| g.trim().is_empty())
        {
            // else every job whose group comes out empty would share one
            self.errs.push(Error::invalid(c.group.pos, &c.group.path, "the group's name is empty here"));
            return None;
        }
        let release = match &job.release {
            None => None,
            Some(r) => {
                let tag_message = self.render_opt(r.tag_message.as_ref(), combo)?;
                let name = self.render_opt(r.name.as_ref(), combo)?;
                let description = self.render_opt(r.description.as_ref(), combo)?;
                let git_ref = self.render_opt(r.git_ref.as_ref(), combo)?;
                let released_at = self.render_opt(r.released_at.as_ref(), combo)?;
                let mut links = Vec::with_capacity(r.links.len());
                for l in &r.links {
                    links.push(PlannedReleaseLink {
                        name: self.render(&l.name, combo)?,
                        url: self.render(&l.url, combo)?,
                        filepath: self.render_opt(l.filepath.as_ref(), combo)?,
                        link_type: l.link_type.clone(),
                    });
                }
                Some(PlannedRelease {
                    tag_name: self.render(&r.tag_name, combo)?,
                    tag_message,
                    name,
                    description,
                    git_ref,
                    released_at,
                    links,
                })
            }
        };
        // read once the steps ended: every step's outputs
        let ids: Vec<String> = job.steps.iter().chain(&job.after).filter_map(|s| s.id.clone()).collect();
        let outputs: Vec<StepVar> = job
            .outputs
            .iter()
            .filter_map(|(k, t)| self.runtime_text(t, combo, Reads::Steps(&ids)).map(|value| StepVar { name: k.clone(), value }))
            .collect();

        let mut steps = Vec::new();
        let mut taken = ids;
        let checks_out = job
            .steps
            .iter()
            .chain(&job.after)
            .any(|s| matches!(&s.kind, StepSpecKind::Uses { action, .. } if shims::find(action) == Some(shims::Shim::Checkout)));
        if job.checkout.enabled && !checks_out {
            let id = fresh_id("checkout", &mut taken);
            steps.push(transfer_step(
                id,
                "Checkout".into(),
                StepKind::Checkout(self.checkout(job.checkout.depth, job.checkout.lfs, job.checkout.submodules)),
                When::Success,
            ));
        }
        let mut cache_files = Vec::new();
        let mut caches = Vec::new();
        for (i, c) in job.caches.iter().enumerate() {
            let Some(cache) = self.cache(c, combo) else { continue };
            let files = |s: &CacheSpec| match &s.key {
                CacheKey::Files { files, .. } => Some(files.clone()),
                CacheKey::Text(_) => None,
            };
            if caches.iter().any(|(o, k): &(&CacheSpec, proto::Cache)| k.key == cache.key && files(o) == files(c)) {
                self.errs.push(Error::invalid(c.pos, &c.path, format!("another cache of this job has the key `{}`", cache.key)));
                continue;
            }
            if c.policy.pulls() {
                let id = fresh_id(&format!("cache-restore-{}", i + 1), &mut taken);
                if let CacheKey::Files { files, .. } = &c.key {
                    cache_files.push((id.clone(), files.clone()));
                }
                let name = format!("Restore cache {}", cache_label(c, &cache));
                steps.push(transfer_step(id, name, StepKind::RestoreCache(cache.clone()), When::Success));
            }
            caches.push((c, cache));
        }
        let all = job.steps.iter().map(|s| (s, false)).chain(job.after.iter().map(|s| (s, true)));
        // the ids a step's expressions may read: those of the steps before it
        let mut earlier: Vec<String> = Vec::new();
        let mut shimmed = JobShims::default();
        for (i, (s, after)) in all.enumerate() {
            if let Some(step) = self.step(s, combo, &mut taken, &earlier, i + 1, after, &mut shimmed) {
                steps.push(step);
            }
            earlier.extend(s.id.clone());
        }
        // `actions/cache`'s post steps, in reverse order as GitHub runs them
        steps.extend(std::mem::take(&mut shimmed.saves).into_iter().rev());
        cache_files.append(&mut shimmed.cache_files);
        for (i, (c, cache)) in caches.into_iter().enumerate() {
            if c.policy.pushes() {
                let id = fresh_id(&format!("cache-save-{}", i + 1), &mut taken);
                if let CacheKey::Files { files, .. } = &c.key {
                    cache_files.push((id.clone(), files.clone()));
                }
                let name = format!("Save cache {}", cache_label(c, &cache));
                // saving takes no fallbacks
                let cache = proto::Cache { fallback_keys: vec![], ..cache };
                steps.push(transfer_step(id, name, StepKind::SaveCache(cache), on_outcome(c.when)));
            }
        }
        let mut artifacts = match &job.artifacts {
            Some(a) => self.artifacts(a, combo).map(|art| (art, a.when)),
            None => None,
        };
        let uploaded: Vec<String> = shimmed.uploads.iter().map(|u| u.name.clone()).collect();
        for u in std::mem::take(&mut shimmed.uploads) {
            let (art, when) =
                artifacts.get_or_insert_with(|| (proto::Artifacts { archive: None, reports: vec![], expire_in: None }, u.when));
            let clash = if *when != u.when {
                Some("the job's artifacts are uploaded once, when it ends: its uploads need the same `if:`")
            } else if u.expire_in.is_some() && art.expire_in.is_some() && art.expire_in != u.expire_in {
                Some("the job's artifacts are kept as one archive: its uploads need the same `retention-days`")
            } else {
                None
            };
            if let Some(m) = clash {
                self.errs.push(Error::unsupported(u.pos, &format!("{}.uses", u.path), m));
                continue;
            }
            art.expire_in = art.expire_in.take().or(u.expire_in);
            let archive = art.archive.get_or_insert_with(proto::Paths::default);
            archive.paths.extend(u.paths.paths);
            archive.exclude.extend(u.paths.exclude);
        }
        if let Some((art, when)) = artifacts {
            let id = fresh_id("artifacts-upload", &mut taken);
            steps.push(transfer_step(id, "Upload artifacts".into(), StepKind::UploadArtifacts(art), on_outcome(when)));
        }

        let planned = PlannedJob {
            key: job.key.clone(),
            name,
            matrix: combo.map(<[_]>::to_vec).unwrap_or_default(),
            needs: vec![],
            when,
            allow_failure: job.allow_failure.clone(),
            retry: job.retry.clone(),
            timeout_secs: job.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS),
            runs_on,
            image: image?,
            services,
            env,
            runtime_env,
            steps,
            cache_files,
            coverage: job.coverage.clone(),
            outputs,
            environment,
            id_tokens: job.id_tokens.clone(),
            secrets: job.secrets.clone(),
            pages: job.pages.clone(),
            release,
            resource_group,
            cancel_in_progress: job.concurrency.as_ref().is_some_and(|c| c.cancel_in_progress),
            artifacts_from: vec![],
            node: None,
            fail_fast: job.matrix.as_ref().is_some_and(|m| m.fail_fast),
            manual_confirmation: job.manual_confirmation.clone(),
        };
        Some((planned, status_when, Shimmed { downloads: shimmed.downloads, uploaded }))
    }

    fn paths(&mut self, paths: &[Text], exclude: &[Text], combo: Option<&[(String, String)]>) -> Option<proto::Paths> {
        let paths = paths.iter().map(|t| self.render(t, combo)).collect::<Option<Vec<_>>>()?;
        let exclude = exclude.iter().map(|t| self.render(t, combo)).collect::<Option<Vec<_>>>()?;
        Some(proto::Paths { paths, exclude })
    }

    /// A cache with its key rendered, or the prefix of a key made from files.
    fn cache(&mut self, c: &CacheSpec, combo: Option<&[(String, String)]>) -> Option<proto::Cache> {
        let (key, at) = match &c.key {
            CacheKey::Text(t) => (self.render(t, combo)?, t),
            CacheKey::Files { prefix: Some(t), .. } => (self.render(t, combo)?, t),
            CacheKey::Files { prefix: None, .. } => (String::new(), &Text { value: String::new(), pos: c.pos, path: c.path.clone() }),
        };
        let key = key.trim().to_owned();
        let files_key = matches!(c.key, CacheKey::Files { .. });
        if let Err(e) = check_cache_key(&key, files_key) {
            self.errs.push(Error::invalid(at.pos, &at.path, e));
            return None;
        }
        let mut fallback_keys = Vec::new();
        for t in &c.fallback_keys {
            let k = self.render(t, combo)?.trim().to_owned();
            if let Err(e) = check_fallback_key(&k) {
                self.errs.push(Error::invalid(t.pos, &t.path, e));
                return None;
            }
            fallback_keys.push(k);
        }
        if fallback_keys.len() > MAX_FALLBACK_KEYS {
            self.errs.push(Error::invalid(
                c.pos,
                &format!("{}.fallback-keys", c.path),
                format!("at most {MAX_FALLBACK_KEYS} fallback keys"),
            ));
            return None;
        }
        Some(proto::Cache { key, files: self.paths(&c.paths, &c.exclude, combo)?, fallback_keys })
    }

    fn artifacts(&mut self, a: &ArtifactsSpec, combo: Option<&[(String, String)]>) -> Option<proto::Artifacts> {
        let archive = if a.paths.is_empty() { None } else { Some(self.paths(&a.paths, &a.exclude, combo)?) };
        let mut reports = Vec::new();
        for (file_type, paths) in &a.reports {
            let paths = paths.iter().map(|t| self.render(t, combo)).collect::<Option<Vec<_>>>()?;
            reports.push(proto::Report { file_type: file_type.clone(), paths });
        }
        Some(proto::Artifacts { archive, reports, expire_in: a.expire_in.clone() })
    }

    #[expect(clippy::too_many_arguments)]
    fn step(
        &mut self,
        s: &StepSpec,
        combo: Option<&[(String, String)]>,
        taken: &mut Vec<String>,
        earlier: &[String],
        n: usize,
        after: bool,
        shimmed: &mut JobShims,
    ) -> Option<proto::Step> {
        // an `after:` step runs whatever happened, unless a status call says
        // which outcome of the job it is for (`if: failure()`), as on GitHub
        let mut when = if after { When::Always } else { When::Success };
        let mut condition = None;
        if let Some(c) = &s.condition {
            match self.condition(c, combo, Some(earlier))? {
                Cond::Decided(false) => return None,
                Cond::Decided(true) => {}
                Cond::Status(w) => when = w,
                Cond::Runtime(src) => condition = Some(src),
            }
        }
        let id = match &s.id {
            Some(id) => id.clone(),
            None => fresh_id(&format!("step-{n}"), taken),
        };
        let (kind, default_name) = match &s.kind {
            StepSpecKind::Run { script, shell } => {
                let script = self.runtime_text(script, combo, Reads::Steps(earlier))?;
                let shell = shell.clone().or_else(|| self.wf.defaults.shell.clone()).unwrap_or(Shell::Sh);
                let shown = script.to_string();
                let first = shown.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim();
                let mut label: String = first.chars().take(60).collect();
                if label.len() < first.len() {
                    label.push('…');
                }
                (StepKind::Run { script, shell }, format!("Run {label}"))
            }
            StepSpecKind::Uses { action, with, .. } if let Some(shim) = shims::find(action) => {
                match self.shim(shim, s, with, combo, &id, taken, when, condition.as_deref(), shimmed)? {
                    shims::Planned::Step(kind, name) => (kind, name),
                    shims::Planned::Elsewhere => return None,
                }
            }
            StepSpecKind::Uses { action, reference, with } => {
                use crate::refs::ActionRef;
                // a commit already is pinned; else the server pins it when it creates the pipeline
                let commit = |r: &str| {
                    if r.len() == 40 && r.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                        r.to_owned()
                    } else {
                        String::new()
                    }
                };
                let source = match action {
                    ActionRef::Local { path } => proto::ActionSource::Local { path: path.clone() },
                    ActionRef::Oci { reference, file } => {
                        proto::ActionSource::Oci { reference: reference.clone(), digest: String::new(), file: file.clone() }
                    }
                    ActionRef::GitHub { path, git_ref, .. } | ActionRef::Git { path, git_ref, .. } => {
                        proto::ActionSource::Git { reference: reference.clone(), sha: commit(git_ref), path: path.clone() }
                    }
                    ActionRef::Docker { .. } => proto::ActionSource::Docker { reference: reference.clone(), digest: String::new() },
                };
                let mut inputs = Vec::with_capacity(with.len());
                for (name, t) in with {
                    inputs.push(StepVar { name: name.clone(), value: self.runtime_text(t, combo, Reads::Steps(earlier))? });
                }
                (StepKind::Action(proto::Action { source, with: inputs }), format!("Run {reference}"))
            }
        };
        let name = match &s.name {
            Some(t) => self.render(t, combo)?,
            None => default_name,
        };
        let working_directory = match s.working_directory.as_ref().or(self.wf.defaults.working_directory.as_ref()) {
            Some(t) => Some(self.render(t, combo)?),
            None => None,
        };
        Some(proto::Step {
            id,
            name,
            kind,
            env: self.step_env(&s.env, combo, earlier),
            working_directory,
            timeout_secs: s.timeout_secs,
            when,
            condition,
            continue_on_error: s.continue_on_error,
        })
    }
}

/// Whether a text's expressions read `matrix`.
fn uses_matrix(text: &str) -> bool {
    expr::template(text).is_ok_and(|parts| parts.iter().any(|p| matches!(p, Part::Expr { expr, .. } if expr.uses("matrix"))))
}

pub(crate) fn fresh_id(base: &str, taken: &mut Vec<String>) -> String {
    let mut id = base.to_owned();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    taken.push(id.clone());
    id
}

/// The workflow's `concurrency` group for a pipeline of `ctx`, and whether
/// a new pipeline cancels the others of the group (`cancel-in-progress`).
/// None too when its `if:` is false: it makes no pipeline.
pub fn concurrency(wf: &Workflow, ctx: &Context) -> Result<Option<(String, bool)>, Errors> {
    let Some(c) = &wf.concurrency else { return Ok(None) };
    let inputs = resolve_inputs(wf, &ctx.inputs, ctx.event == Event::Manual).unwrap_or_default();
    let mut p = Planner { wf, ctx, inputs, errs: Vec::new(), needs: Vec::new(), size: 0 };
    if p.runs() == Some(false) {
        return Ok(None);
    }
    match p.render(&c.group, None) {
        // else every pipeline whose group comes out empty would share one
        Some(group) if group.trim().is_empty() => {
            Err(with_file(wf, vec![Error::invalid(c.group.pos, &c.group.path, "the group's name is empty here")]))
        }
        Some(group) => Ok(Some((group, c.cancel_in_progress))),
        None => Err(with_file(wf, p.errs)),
    }
}

/// `errs`, each naming `wf`'s file, in the order of the file.
fn with_file(wf: &Workflow, errs: Vec<Error>) -> Errors {
    let mut errs: Vec<Error> = errs
        .into_iter()
        .map(|mut e| {
            e.file = wf.file.clone();
            e
        })
        .collect();
    errs.sort_by_key(|e| e.pos);
    errs.dedup();
    Errors(errs)
}

/// The jobs of the pipeline `ctx` creates from `wf`, in an order where every
/// job comes after its needs. Empty when the workflow's `if:` is false, or
/// every job's.
/// Doesn't check that `ctx.event` triggers the workflow: see
/// [`Workflow::triggered_by`].
pub fn plan(wf: &Workflow, ctx: &Context) -> Result<Vec<PlannedJob>, Errors> {
    let with_file = |errs: Vec<Error>| with_file(wf, errs);
    let (inputs, refused) = match resolve_inputs(wf, &ctx.inputs, ctx.event == Event::Manual) {
        Ok(inputs) => (inputs, None),
        Err(e) => (IndexMap::new(), Some(Error::invalid(Pos::START, "on.manual.inputs", e))),
    };
    let mut p = Planner { wf, ctx, inputs, errs: Vec::new(), needs: Vec::new(), size: 0 };
    // a workflow that wouldn't run isn't asked for its inputs, unless its `if:` reads them
    let reads_inputs = wf.condition.as_ref().is_some_and(|c| c.expr.uses("inputs"));
    let runs = if refused.is_some() && reads_inputs { None } else { p.runs() };
    match (runs, refused) {
        (Some(false), _) => return Ok(vec![]),
        (_, Some(e)) => return Err(with_file(vec![e])),
        (None, None) => return Err(with_file(p.errs)),
        (Some(true), None) => {}
    }

    // needs first: the parser refused cycles, so this ends
    let mut order: Vec<&Job> = Vec::with_capacity(wf.jobs.len());
    while order.len() < wf.jobs.len() {
        let before = order.len();
        for job in wf.jobs.values() {
            if !order.iter().any(|j| j.key == job.key)
                && job.needs.iter().all(|(n, _)| order.iter().any(|j| j.key == *n) || !wf.jobs.contains_key(n))
            {
                order.push(job);
            }
        }
        if order.len() == before {
            return Err(with_file(vec![Error::invalid(Pos::START, "jobs", "the jobs' needs form a cycle")]));
        }
    }

    // key → names of its planned jobs
    let mut planned_names: IndexMap<String, Vec<String>> = IndexMap::new();
    // planned job → the artifact names its `actions/upload-artifact` steps gave
    let mut uploads: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let mut out: Vec<PlannedJob> = Vec::new();
    'jobs: for job in order {
        // its paths let none of the changed files through: like a false `if:`
        if !crate::trigger::paths_ok(job.paths.as_deref(), job.paths_ignore.as_deref(), ctx.event.changed()) {
            continue;
        }
        if let Some(patterns) = &job.exists {
            match &ctx.files {
                Ok(files) if crate::trigger::exists_ok(patterns, files) => {}
                Ok(_) => continue,
                Err(why) => {
                    p.errs.push(Error::invalid(job.pos, &format!("jobs.{}.exists", job.key), why.as_str()));
                    continue;
                }
            }
        }
        let combos: Vec<Option<Vec<(String, String)>>> = match &job.matrix {
            None => vec![None],
            Some(m) => match expand(m) {
                Ok(c) => c.into_iter().map(Some).collect(),
                Err(e) => {
                    p.errs.push(Error::invalid(m.pos, &format!("jobs.{}.matrix", job.key), e));
                    continue;
                }
            },
        };
        let mut names = Vec::new();
        for combo in combos {
            let before = p.size;
            let made = p.job(job, combo.as_deref());
            if p.full() {
                break 'jobs;
            }
            let Some((mut planned, status, shimmed)) = made else { continue };
            // a need with no planned job (its `if:` was false) skips this
            // job too, unless it runs whatever happened
            let mut needs = Vec::new();
            let mut skipped = false;
            for (need, _) in &job.needs {
                match planned_names.get(need) {
                    Some(n) if !n.is_empty() => needs.extend(n.iter().cloned()),
                    _ if status == Some(When::Always) || planned.when == JobWhen::Always => {}
                    _ if job.needs_optional.contains(need) => {}
                    _ => skipped = true,
                }
            }
            if skipped {
                continue;
            }
            // (need, its planned job) whose artifacts it takes
            let takes: Vec<(&str, &String)> = job
                .needs
                .iter()
                .filter(|(need, _)| !job.needs_no_artifacts.contains(need))
                .flat_map(|(need, _)| planned_names.get(need).into_iter().flatten().map(move |n| (need.as_str(), n)))
                .collect();
            planned.artifacts_from = takes.iter().map(|(_, n)| (*n).clone()).collect();
            // the archives of its needs that keep one, after the checkout and the caches
            let keeps = |need: &str| wf.jobs.get(need).and_then(|j| j.artifacts.as_ref()).is_some_and(|a| !a.paths.is_empty());
            let from: Vec<proto::ArtifactSource> = takes
                .iter()
                .filter(|(need, _)| keeps(need))
                .map(|(_, name)| proto::ArtifactSource { id: 0, name: (*name).clone() })
                .collect();
            if !from.is_empty() {
                let at = planned.steps.iter().position(|s| !matches!(s.kind, StepKind::Checkout(_) | StepKind::RestoreCache(_)));
                let mut taken: Vec<String> = planned.steps.iter().map(|s| s.id.clone()).collect();
                let id = fresh_id("artifacts-download", &mut taken);
                let step = transfer_step(id, "Download artifacts".into(), StepKind::DownloadArtifacts { from }, When::Success);
                planned.steps.insert(at.unwrap_or(planned.steps.len()), step);
            }
            // `actions/download-artifact`: the needed jobs that uploaded that name, or all;
            // with a need left out (optional, or `when: always`), it may have nothing to get
            let need_left_out = job.needs.iter().any(|(need, _)| planned_names.get(need).is_none_or(|n| n.is_empty()));
            for d in &shimmed.downloads {
                let from: Vec<proto::ArtifactSource> = job
                    .needs
                    .iter()
                    .flat_map(|(need, _)| planned_names.get(need).into_iter().flatten())
                    .filter(|name| {
                        let up = uploads.get(name.as_str());
                        let keeps_archive = out.iter().any(|o| {
                            o.name == **name
                                && o.steps.iter().any(|s| matches!(&s.kind, StepKind::UploadArtifacts(a) if a.archive.is_some()))
                        });
                        match &d.name {
                            Some(n) => up.is_some_and(|u| u.contains(n)),
                            None => keeps_archive,
                        }
                    })
                    .map(|name| proto::ArtifactSource { id: 0, name: name.clone() })
                    .collect();
                if from.is_empty() && need_left_out {
                    planned.steps.retain(|s| s.id != d.step_id);
                    continue;
                }
                if from.is_empty() {
                    let msg = match &d.name {
                        Some(n) => format!("no job this one needs uploads an artifact named `{n}` (`actions/upload-artifact`)"),
                        None => "no job this one needs keeps artifacts".to_owned(),
                    };
                    p.errs.push(Error::invalid(d.pos, &d.path, msg));
                    continue;
                }
                if let Some(step) = planned.steps.iter_mut().find(|s| s.id == d.step_id) {
                    step.kind = StepKind::DownloadArtifacts { from };
                }
            }
            planned.needs = needs;
            if out.iter().any(|o| o.name == planned.name) {
                p.errs.push(Error::invalid(
                    job.pos,
                    &format!("jobs.{}", job.key),
                    format!("two jobs of this pipeline are named `{}`", planned.name),
                ));
                continue;
            }
            // all it holds: its texts, counted as they were made, and what was only copied
            let rest = json_len(&planned).saturating_sub(p.size - before);
            if let Err(e) = p.grow(rest) {
                p.fail(e, job.pos, &format!("jobs.{}", job.key));
                break 'jobs;
            }
            names.push(planned.name.clone());
            uploads.insert(planned.name.clone(), shimmed.uploaded);
            out.push(planned);
        }
        // a matrix's planned jobs, numbered once those whose `if:` was false are left out
        if job.matrix.is_some() {
            let total = names.len() as u32;
            let first = out.len() - names.len();
            for (i, o) in out[first..].iter_mut().enumerate() {
                o.node = Some((i as u32 + 1, total));
            }
        }
        planned_names.insert(job.key.clone(), names);
    }
    if p.errs.is_empty() { Ok(out) } else { Err(with_file(p.errs)) }
}

/// How long `value` is as JSON, without keeping it.
fn json_len(value: &impl Serialize) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    // one that can't be written counts for what was
    let _ = serde_json::to_writer(&mut count, value);
    count.0
}

/// What a planned job's shims leave for [`plan`]: its downloads, whose jobs
/// are known once its needs are planned, and the names it uploads.
pub(crate) struct Shimmed {
    downloads: Vec<shims::Download>,
    uploaded: Vec<String>,
}

impl Planner<'_> {
    /// A checkout of the pipeline's commit, `depth` commits deep (None: all).
    pub(crate) fn checkout(&self, depth: Option<u32>, lfs: bool, submodules: Option<proto::Submodules>) -> proto::Checkout {
        proto::Checkout {
            url: self.ctx.clone_url.clone(),
            sha: self.ctx.sha.clone(),
            git_ref: self.ctx.git_ref.full(),
            depth,
            lfs,
            base: Some(format!("{}/", self.ctx.server_url.trim_end_matches('/'))),
            submodules,
        }
    }
}

/// A step the runner does itself (a checkout, a transfer): no variables of
/// its own, no `if:`.
pub(crate) fn transfer_step(id: String, name: String, kind: StepKind, when: When) -> proto::Step {
    proto::Step {
        id,
        name,
        kind,
        env: vec![],
        working_directory: None,
        timeout_secs: None,
        when,
        condition: None,
        continue_on_error: false,
    }
}

/// What runtime expressions of a text may read.
#[derive(Clone, Copy)]
enum Reads<'a> {
    /// None: the value is decided when the pipeline is created.
    Nothing,
    /// The job's (no step): a job's `env:`.
    Job,
    /// A step's, which may read these earlier steps.
    Steps(&'a [String]),
}

/// How an `if:` came out.
enum Cond {
    Decided(bool),
    /// A lone `success()`, `failure()` or `always()`.
    Status(When),
    /// For the step agent: the condition as written.
    Runtime(String),
}

/// Whether the step agent can evaluate a runtime expression: the contexts
/// it fills, read the way it fills them. `steps` are the ids of the earlier
/// steps (None: none can be read here); status calls only in an `if:`.
fn check_runtime(e: &Expr, steps: Option<&[String]>, in_if: bool, needs: &[(String, Vec<String>)]) -> Result<(), EvalError> {
    let mut found = Ok(());
    e.walk(&mut |x| {
        if found.is_err() {
            return;
        }
        found = match x {
            Expr::Call(f, _) if expr::STATUS_FUNCTIONS.contains(&f.as_str()) && !in_if => {
                Err(EvalError::Invalid(format!("`{f}()` is for `if:`")))
            }
            // the step agent doesn't have them
            Expr::Call(f, _) if expr::PLAN_TIME_FUNCTIONS.contains(&f.as_str()) => Err(EvalError::Invalid(format!(
                "`{f}()` is decided when the pipeline is created: give it values known then (`ref`, `event`, `vars`…)"
            ))),
            Expr::Ctx(path) => check_runtime_path(path, steps, needs),
            _ => Ok(()),
        };
    });
    found
}

fn check_runtime_path(path: &[String], steps: Option<&[String]>, needs: &[(String, Vec<String>)]) -> Result<(), EvalError> {
    let r = expr::RuntimeRef::of(path)?;
    if let Some(job) = r.needed_job() {
        let Some((_, outputs)) = needs.iter().find(|(k, _)| k == job) else {
            return Err(EvalError::Invalid(format!("this job doesn't need `{job}`: add it to `needs:` to read `needs.{job}`")));
        };
        if let expr::RuntimeRef::NeedsOutput { name, .. } = r
            && !outputs.iter().any(|o| o == name)
        {
            return Err(EvalError::Invalid(format!("`{job}` has no output `{name}`: declare it in its `outputs:`")));
        }
        return Ok(());
    }
    let Some(step) = r.step() else { return Ok(()) };
    match steps {
        None => Err(EvalError::Invalid("`steps` can only be read by a step".into())),
        Some(ids) if !ids.iter().any(|i| i == step) => {
            Err(EvalError::Invalid(format!("no earlier step of this job has the id `{step}`: give that step `id: {step}`")))
        }
        Some(_) => Ok(()),
    }
}

/// The key, or for a key made from files, its prefix and the files.
fn cache_label(c: &CacheSpec, cache: &proto::Cache) -> String {
    match &c.key {
        CacheKey::Files { files, .. } if cache.key.is_empty() => format!("({})", files.join(", ")),
        CacheKey::Files { files, .. } => format!("{} ({})", cache.key, files.join(", ")),
        CacheKey::Text(_) => cache.key.clone(),
    }
}

fn on_outcome(o: OnOutcome) -> When {
    match o {
        OnOutcome::Success => When::Success,
        OnOutcome::Failure => When::Failure,
        OnOutcome::Always => When::Always,
    }
}

/// A cache key names a file on the runner and a blob on the server: no `/`,
/// nothing hidden, not too long. A key made from files may have an empty
/// prefix (the server adds the files' hash).
/// Most files or patterns a cache key hashes.
pub const MAX_HASH_PATTERNS: usize = 32;
pub(crate) use forgust_runner_protocol::transfer::MAX_FALLBACK_KEYS;

/// A restore's fallback: a non-empty prefix of a key.
pub(crate) fn check_fallback_key(key: &str) -> Result<(), String> {
    if key.is_empty() {
        return Err("a fallback key is empty: it is the start of an older cache's key".into());
    }
    check_cache_key(key, false)
}

/// A file or pattern a cache key hashes (`hashFiles`): in the workspace,
/// and a pattern the server can match.
pub(crate) fn check_hash_pattern(p: &str) -> Result<(), String> {
    let path = p.trim_prefix('!');
    if path.is_empty() || path.starts_with('/') || path.split('/').any(|c| c == "..") || path.contains('\\') {
        return Err(format!("`{p}`: files to hash are in the workspace: no leading `/`, no `..` or `\\`"));
    }
    crate::hash_files::HashFiles::new(&[p]).map(|_| ())
}

pub(crate) fn check_cache_key(key: &str, files: bool) -> Result<(), String> {
    if key.is_empty() && !files {
        return Err("the cache key is empty".into());
    }
    if key.len() > 200 {
        return Err("a cache key has at most 200 characters".into());
    }
    if key.contains(['/', '\\']) || key.starts_with('.') || key.chars().any(char::is_control) {
        return Err(format!("`{key}`: a cache key has no `/` or `\\`, doesn't start with `.`, and has no control characters"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matrix(axes: &[(&str, &[&str])], include: &[&[(&str, &str)]], exclude: &[&[(&str, &str)]]) -> Matrix {
        let combos = |l: &[&[(&str, &str)]]| l.iter().map(|c| c.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()).collect();
        Matrix {
            pos: Pos::START,
            axes: axes.iter().map(|(a, v)| (a.to_string(), v.iter().map(|s| s.to_string()).collect())).collect(),
            include: combos(include),
            exclude: combos(exclude),
            fail_fast: false,
        }
    }

    fn show(c: &[Vec<(String, String)>]) -> Vec<String> {
        c.iter().map(|c| c.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",")).collect()
    }

    fn workflow(src: &str) -> Workflow {
        crate::parse(src, "w.yml").unwrap_or_else(|e| panic!("{e}"))
    }

    fn ctx(event: Event) -> Context {
        let r = GitRef::Branch("main".into());
        Context {
            event,
            git_ref: r,
            sha: "abc".into(),
            repository: "o/r".into(),
            server_url: "https://f.example".into(),
            clone_url: "https://f.example/o/r.git".into(),
            actor: "a".into(),
            vars: IndexMap::new(),
            unread_vars: Default::default(),
            inputs: IndexMap::new(),
            base_ref: None,
            head_ref: None,
            runs_on_images: Default::default(),
            files: Err("not listed".into()),
        }
    }

    fn script(j: &PlannedJob) -> &str {
        j.steps.iter().find_map(|s| if let StepKind::Run { script, .. } = &s.kind { script.as_plain() } else { None }).unwrap()
    }

    #[test]
    fn inputs_are_the_manual_runs_only() {
        let wf = workflow(
            "on:\n  push:\n  manual:\n    inputs:\n      target: { required: true }\n      level: { default: quick }\n\
             defaults: { image: alpine }\njobs:\n  t: { steps: [{ run: 'go [${{ inputs.target }}] [${{ inputs.level }}]' }] }\n",
        );
        let push = ctx(Event::Push { git_ref: GitRef::Branch("main".into()), changed: None });
        // a push runs, with the inputs empty (GitHub's `inputs` on other events)
        assert_eq!(script(&plan(&wf, &push).unwrap()[0]), "go [] []");
        let mut manual = ctx(Event::Manual);
        assert!(plan(&wf, &manual).unwrap_err().to_string().contains("input `target` is required"));
        manual.inputs.insert("target".into(), "prod".into());
        assert_eq!(script(&plan(&wf, &manual).unwrap()[0]), "go [prod] [quick]");
        manual.inputs.insert("nope".into(), "x".into());
        assert!(plan(&wf, &manual).unwrap_err().to_string().contains("the workflow has no input `nope`"));
    }

    #[test]
    fn a_named_matrix_job_gets_its_values_unless_it_places_them() {
        let wf = workflow(
            "on: push\ndefaults: { image: alpine }\njobs:\n  \
             a: { name: Build, matrix: { os: [linux, mac], v: ['1'] }, steps: [{ run: x }] }\n  \
             b: { name: 'Test on ${{ matrix.os }}', matrix: { os: [linux, mac] }, steps: [{ run: x }] }\n  \
             c: { name: 'Lint ${{ ref }}', steps: [{ run: x }] }\n",
        );
        let jobs = plan(&wf, &ctx(Event::Push { git_ref: GitRef::Branch("main".into()), changed: None })).unwrap();
        let names: Vec<&str> = jobs.iter().map(|j| j.name.as_str()).collect();
        assert_eq!(names, ["Build (linux, 1)", "Build (mac, 1)", "Test on linux", "Test on mac", "Lint main"]);
    }

    #[test]
    fn matrix_like_github() {
        // GitHub's documented example
        let m = matrix(
            &[("fruit", &["apple", "pear"]), ("animal", &["cat", "dog"])],
            &[
                &[("color", "green")],
                &[("color", "pink"), ("animal", "cat")],
                &[("fruit", "apple"), ("shape", "circle")],
                &[("fruit", "banana")],
                &[("fruit", "banana"), ("animal", "cat")],
            ],
            &[],
        );
        assert_eq!(
            show(&expand(&m).unwrap()),
            [
                "fruit=apple,animal=cat,color=pink,shape=circle",
                "fruit=apple,animal=dog,color=green,shape=circle",
                "fruit=pear,animal=cat,color=pink",
                "fruit=pear,animal=dog,color=green",
                "fruit=banana",
                "fruit=banana,animal=cat",
            ]
        );
        let m = matrix(&[("os", &["linux", "mac"]), ("v", &["1", "2"])], &[], &[&[("os", "mac"), ("v", "1")]]);
        assert_eq!(show(&expand(&m).unwrap()), ["os=linux,v=1", "os=linux,v=2", "os=mac,v=2"]);
        let big: Vec<String> = (0..20).map(|i| i.to_string()).collect();
        let big: Vec<&str> = big.iter().map(String::as_str).collect();
        assert!(expand(&matrix(&[("a", &big), ("b", &big)], &[], &[])).is_err());
    }
}
