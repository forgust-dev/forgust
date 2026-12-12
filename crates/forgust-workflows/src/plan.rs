//! From a workflow and an event to the jobs of one pipeline: inputs checked,
//! matrices expanded, `if:` decided, expressions known at creation filled
//! in, and each job turned into the steps a Forgust runner runs.
//!
//! Runtime expressions (`steps`, `env`, `secrets`, `job`, `runner`, the
//! status functions) are checked here and left for the step agent, as
//! source. What the runner can't run yet (actions, job outputs) is refused
//! here with "not supported yet", rather than failing on the runner.

use forgust_runner_protocol::job::{self as proto, EnvVar, Piece, Shell, StepKind, StepVar, When};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Errors, Pos};
use crate::expr::{self, EvalError, Expr, Moment, Part, Scope, Val};
use crate::model::*;
use crate::trigger::{Event, GitRef};

/// Most jobs one matrix may expand into.
pub const MAX_MATRIX: usize = 256;
/// A job's timeout when it sets none.
pub const DEFAULT_TIMEOUT_SECS: u64 = 3600;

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
    /// For a manual run: the inputs given.
    pub inputs: IndexMap<String, String>,
    /// For a merge request: its target and source branches.
    pub base_ref: Option<String>,
    pub head_ref: Option<String>,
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
    pub image: proto::Image,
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
            // the server adds them
            registry_credentials: vec![],
            action_sources: vec![],
        }
    }
}

/// The values of the inputs: those given, checked, then the defaults. Like
/// GitHub's `workflow_dispatch` inputs, they are the manual run's only: for
/// any other event, the declared inputs are empty (no default, nothing
/// required).
pub(crate) fn resolve_inputs(wf: &Workflow, given: &IndexMap<String, String>, manual: bool) -> Result<IndexMap<String, String>, String> {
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
            ("github", Some(k)) => leaf(match k {
                "ref" => ctx.git_ref.full(),
                "ref_name" => ctx.git_ref.short().to_owned(),
                "ref_type" => (if matches!(ctx.git_ref, GitRef::Tag(_)) { "tag" } else { "branch" }).to_owned(),
                "sha" => ctx.sha.clone(),
                "event_name" => ctx.event.name().to_owned(),
                "repository" => ctx.repository.clone(),
                "repository_owner" => ctx.repository.rsplit_once('/').map_or("", |(o, _)| o).to_owned(),
                "server_url" => ctx.server_url.clone(),
                "actor" | "triggering_actor" => ctx.actor.clone(),
                "base_ref" => ctx.base_ref.clone().unwrap_or_default(),
                "head_ref" => ctx.head_ref.clone().unwrap_or_default(),
                _ => {
                    return Err(EvalError::Unsupported(format!("`{name}` (this part of the `github` context isn't filled yet)")));
                }
            }),
            (ctx_name, None) => invalid(format!("`{ctx_name}` alone has no value: write `{ctx_name}.NAME`")),
            _ => invalid(format!("unknown `{name}`")),
        }
    }
}

struct Planner<'a> {
    wf: &'a Workflow,
    ctx: &'a Context,
    inputs: IndexMap<String, String>,
    errs: Vec<Error>,
}

impl Planner<'_> {
    fn fail(&mut self, e: EvalError, pos: Pos, path: &str) {
        self.errs.push(match e {
            EvalError::Invalid(m) => Error::invalid(pos, path, m),
            EvalError::Unsupported(m) => Error::unsupported(pos, path, m),
        });
    }

    fn scope<'s>(&'s self, matrix: Option<&'s [(String, String)]>) -> PlanScope<'s> {
        PlanScope { ctx: self.ctx, inputs: &self.inputs, matrix }
    }

    /// A text with the expressions known now filled in; one only known
    /// while the job runs is refused.
    fn render(&mut self, t: &Text, matrix: Option<&[(String, String)]>) -> Option<String> {
        match self.runtime_text(t, matrix, Reads::Nothing)? {
            proto::Text::Plain(s) => Some(s),
            // runtime_text refused them
            proto::Text::Parts(_) => None,
        }
    }

    /// A text for the step agent: what is known now filled in, runtime
    /// expressions checked (against what `reads` allows) and kept as source.
    fn runtime_text(&mut self, t: &Text, matrix: Option<&[(String, String)]>, reads: Reads) -> Option<proto::Text> {
        let filled = expr::template(&t.value).map_err(EvalError::Invalid).and_then(|parts| {
            parts
                .into_iter()
                .map(|p| match p {
                    Part::Text(s) => Ok(Piece::Text(s)),
                    Part::Expr { src, expr } => match (expr.moment().map_err(EvalError::Invalid)?, reads) {
                        (Moment::Runtime, Reads::Nothing) => Err(EvalError::Invalid(format!(
                            "`{}` is only known while the job runs, and this value is decided when the pipeline is created",
                            expr.runtime_part().unwrap_or(src)
                        ))),
                        (Moment::Runtime, Reads::Job) => check_runtime(&expr, None, false).map(|()| Piece::Expr(src)),
                        (Moment::Runtime, Reads::Steps(ids)) => check_runtime(&expr, Some(ids), false).map(|()| Piece::Expr(src)),
                        _ => expr::eval(&expr, &self.scope(matrix)).map(|v| Piece::Text(v.to_string())),
                    },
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
    fn condition(&mut self, c: &Condition, matrix: Option<&[(String, String)]>, steps: Option<&[String]>) -> Option<Cond> {
        let decided = match (c.expr.as_status(), c.expr.moment()) {
            (Some("success"), _) => Ok(Cond::Status(When::Success)),
            (Some("failure"), _) => Ok(Cond::Status(When::Failure)),
            (Some("always"), _) => Ok(Cond::Status(When::Always)),
            (_, Err(e)) => Err(EvalError::Invalid(e)),
            (_, Ok(Moment::Runtime)) => match steps {
                Some(_) => check_runtime(&c.expr, steps, true).map(|()| Cond::Runtime(c.src.clone())),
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
        Some(proto::Image { name, entrypoint: spec.entrypoint.clone(), credentials: None })
    }

    fn job(&mut self, job: &Job, combo: Option<&[(String, String)]>) -> Option<(PlannedJob, Option<When>)> {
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

        let spec = job.image.as_ref().or(self.wf.defaults.image.as_ref());
        let image = match spec {
            Some(s) => self.image(s, combo),
            None => {
                self.errs.push(Error::invalid(job.pos, &path, "no image"));
                None
            }
        };
        let runs_on_src = if job.runs_on.is_empty() { &self.wf.defaults.runs_on } else { &job.runs_on };
        let mut runs_on = Vec::new();
        for t in runs_on_src {
            if let Some(tag) = self.render(t, combo) {
                let tag = tag.trim().to_owned();
                if !tag.is_empty() && !runs_on.contains(&tag) {
                    runs_on.push(tag);
                }
            }
        }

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

        let mut steps = Vec::new();
        let mut taken: Vec<String> = job.steps.iter().chain(&job.after).filter_map(|s| s.id.clone()).collect();
        if job.checkout.enabled {
            let id = fresh_id("checkout", &mut taken);
            steps.push(proto::Step {
                id,
                name: "Checkout".into(),
                kind: StepKind::Checkout(proto::Checkout {
                    url: self.ctx.clone_url.clone(),
                    sha: self.ctx.sha.clone(),
                    git_ref: self.ctx.git_ref.full(),
                    depth: job.checkout.depth,
                }),
                env: vec![],
                working_directory: None,
                timeout_secs: None,
                when: When::Success,
                condition: None,
                continue_on_error: false,
            });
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
        for (i, (s, after)) in all.enumerate() {
            if let Some(step) = self.step(s, combo, &mut taken, &earlier, i + 1, after) {
                steps.push(step);
            }
            earlier.extend(s.id.clone());
        }
        for (i, (c, cache)) in caches.into_iter().enumerate() {
            if c.policy.pushes() {
                let id = fresh_id(&format!("cache-save-{}", i + 1), &mut taken);
                if let CacheKey::Files { files, .. } = &c.key {
                    cache_files.push((id.clone(), files.clone()));
                }
                let name = format!("Save cache {}", cache_label(c, &cache));
                steps.push(transfer_step(id, name, StepKind::SaveCache(cache), on_outcome(c.when)));
            }
        }
        if let Some(a) = &job.artifacts
            && let Some(artifacts) = self.artifacts(a, combo)
        {
            let id = fresh_id("artifacts-upload", &mut taken);
            steps.push(transfer_step(id, "Upload artifacts".into(), StepKind::UploadArtifacts(artifacts), on_outcome(a.when)));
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
        };
        Some((planned, status_when))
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
        Some(proto::Cache { key, files: self.paths(&c.paths, &c.exclude, combo)? })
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

    fn step(
        &mut self,
        s: &StepSpec,
        combo: Option<&[(String, String)]>,
        taken: &mut Vec<String>,
        earlier: &[String],
        n: usize,
        after: bool,
    ) -> Option<proto::Step> {
        let mut when = if after { When::Always } else { When::Success };
        let mut condition = None;
        if let Some(c) = &s.condition {
            match self.condition(c, combo, Some(earlier))? {
                Cond::Decided(false) => return None,
                Cond::Decided(true) => {}
                Cond::Status(w) if !after => when = w,
                Cond::Status(_) => {}
                Cond::Runtime(src) => condition = Some(src),
            }
        }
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
            StepSpecKind::Uses { action, reference, with } => {
                use crate::refs::ActionRef;
                let source = match action {
                    ActionRef::Local { path } => proto::ActionSource::Local { path: path.clone() },
                    // the server pins it when it creates the pipeline
                    ActionRef::Oci { reference, file } => {
                        proto::ActionSource::Oci { reference: reference.clone(), digest: String::new(), file: file.clone() }
                    }
                    ActionRef::GitHub { .. } | ActionRef::Git { .. } | ActionRef::Docker { .. } => {
                        self.errs.push(Error::unsupported(
                            s.pos,
                            &format!("{}.uses", s.path),
                            format!(
                                "`uses: {reference}`: GitHub and container actions run in a later version; \
                                 functions (`func.yml`) run now, from `./path` or `registry.host/path:tag`"
                            ),
                        ));
                        return None;
                    }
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
        let id = match &s.id {
            Some(id) => id.clone(),
            None => fresh_id(&format!("step-{n}"), taken),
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

fn fresh_id(base: &str, taken: &mut Vec<String>) -> String {
    let mut id = base.to_owned();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    taken.push(id.clone());
    id
}

/// The jobs of the pipeline `ctx` creates from `wf`, in an order where every
/// job comes after its needs. Empty when every job's `if:` is false.
/// Doesn't check that `ctx.event` triggers the workflow: see
/// [`Workflow::triggered_by`].
pub fn plan(wf: &Workflow, ctx: &Context) -> Result<Vec<PlannedJob>, Errors> {
    let with_file = |errs: Vec<Error>| {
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
    };
    let inputs = resolve_inputs(wf, &ctx.inputs, ctx.event == Event::Manual)
        .map_err(|e| with_file(vec![Error::invalid(Pos::START, "on.manual.inputs", e)]))?;
    let mut p = Planner { wf, ctx, inputs, errs: Vec::new() };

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
    let mut out: Vec<PlannedJob> = Vec::new();
    for job in order {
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
            let Some((mut planned, status)) = p.job(job, combo.as_deref()) else { continue };
            // a need with no planned job (its `if:` was false) skips this
            // job too, unless it runs whatever happened
            let mut needs = Vec::new();
            let mut skipped = false;
            for (need, _) in &job.needs {
                match planned_names.get(need) {
                    Some(n) if !n.is_empty() => needs.extend(n.iter().cloned()),
                    _ if status == Some(When::Always) || planned.when == JobWhen::Always => {}
                    _ => skipped = true,
                }
            }
            if skipped {
                continue;
            }
            // the archives of its needs that keep one, after the checkout and the caches
            let keeps = |need: &str| wf.jobs.get(need).and_then(|j| j.artifacts.as_ref()).is_some_and(|a| !a.paths.is_empty());
            let from: Vec<proto::ArtifactSource> = job
                .needs
                .iter()
                .filter(|(need, _)| keeps(need) && !job.needs_no_artifacts.contains(need))
                .flat_map(|(need, _)| planned_names.get(need).into_iter().flatten())
                .map(|name| proto::ArtifactSource { id: 0, name: name.clone() })
                .collect();
            if !from.is_empty() {
                let at = planned.steps.iter().position(|s| !matches!(s.kind, StepKind::Checkout(_) | StepKind::RestoreCache(_)));
                let mut taken: Vec<String> = planned.steps.iter().map(|s| s.id.clone()).collect();
                let id = fresh_id("artifacts-download", &mut taken);
                let step = transfer_step(id, "Download artifacts".into(), StepKind::DownloadArtifacts { from }, When::Success);
                planned.steps.insert(at.unwrap_or(planned.steps.len()), step);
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
            names.push(planned.name.clone());
            out.push(planned);
        }
        planned_names.insert(job.key.clone(), names);
    }
    if p.errs.is_empty() { Ok(out) } else { Err(with_file(p.errs)) }
}

fn transfer_step(id: String, name: String, kind: StepKind, when: When) -> proto::Step {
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
fn check_runtime(e: &Expr, steps: Option<&[String]>, in_if: bool) -> Result<(), EvalError> {
    let mut found = Ok(());
    e.walk(&mut |x| {
        if found.is_err() {
            return;
        }
        found = match x {
            Expr::Call(f, _) if expr::STATUS_FUNCTIONS.contains(&f.as_str()) && !in_if => {
                Err(EvalError::Invalid(format!("`{f}()` is for `if:`")))
            }
            Expr::Ctx(path) => check_runtime_path(path, steps),
            _ => Ok(()),
        };
    });
    found
}

fn check_runtime_path(path: &[String], steps: Option<&[String]>) -> Result<(), EvalError> {
    let Some(step) = expr::RuntimeRef::of(path)?.step() else { return Ok(()) };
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
fn check_cache_key(key: &str, files: bool) -> Result<(), String> {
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
            inputs: IndexMap::new(),
            base_ref: None,
            head_ref: None,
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
