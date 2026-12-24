//! `pre` and `post` of JavaScript actions (`pre`, `post`) and Docker
//! actions (`pre-entrypoint`, `post-entrypoint`), GitHub's way: a step's
//! action from a repository runs its `pre` before the job's first step (a
//! local one can't: the checkout isn't there yet), every action whose `main`
//! ran (nested ones too) runs its `post` after the job's steps, the last
//! first, before caches are saved and artifacts uploaded. Each when its
//! `pre-if` / `post-if` holds (`always()` by default). What a phase writes
//! to `$GITHUB_STATE` the later ones read as `STATE_<NAME>`. A failing `pre`
//! or `post` fails the job.
//!
//! A Docker action's `pre` and `post` run in a container of its image, with
//! its `args` and `env`, their entrypoint replaced.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use forgust_func::action::Runs;
use forgust_runner_protocol::agent::ContainerRun;
use forgust_runner_protocol::job::{ActionSource, Step, StepKind};
use forgust_runner_protocol::message::Outcome;

use crate::action::{Called, Deadline, Def, Found};
use crate::js::node_for;
use crate::step::Gate;
use crate::{Agent, Ran, RunScope, files, section_end, section_start};

/// What a phase of an action runs.
#[derive(Clone)]
pub(crate) enum Phase {
    /// A JavaScript action's script, with the runner's Node.
    Node { node: PathBuf, script: PathBuf },
    /// A Docker action's container.
    Container(ContainerRun),
}

/// An action's `post`, kept when its `main` ran.
pub(crate) struct Post {
    /// Its step's number: the log names it after the step, and the step's
    /// `env:`, timeout and `continue-on-error` count.
    n: usize,
    phase: Phase,
    /// `post-if`.
    condition: String,
    /// What the action runs with over its step's environment (taken when
    /// `post` runs, as GitHub does): its inputs, `GITHUB_ACTION_PATH`…, and
    /// the state of `pre` and `main` as `STATE_<NAME>`.
    action_env: Vec<(String, String)>,
}

/// `STATE_<NAME>` for what earlier phases kept, a later value winning.
fn state_env(state: &[(String, String)]) -> Vec<(String, String)> {
    state.iter().map(|(k, v)| (format!("STATE_{k}"), v.clone())).collect()
}

impl Agent {
    /// Run `phase` with step files of its own: how it ended, and what it wrote.
    fn run_phase(&mut self, n: usize, section: &str, phase: Phase, env: &[(String, String)], deadline: Deadline) -> (Ran, files::Written) {
        match phase {
            Phase::Node { node, script } => self.run_node(n, section, &node, &script, env, deadline),
            Phase::Container(run) => self.run_container(n, section, run, env, deadline),
        }
    }

    /// Run an action's `main` (step `n`'s, with `env`, the action's own
    /// variables from `own` on) after what the `pre` of the step's action
    /// kept: its outputs and the variables it set. Its `post`, and when it
    /// runs, is kept for after the job's steps.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn run_main(
        &mut self,
        n: usize,
        section: &str,
        main: Phase,
        post: Option<(Phase, &str)>,
        mut env: Vec<(String, String)>,
        own: usize,
        deadline: Deadline,
    ) -> Result<Called, Ran> {
        // a nested action has none
        env.extend(state_env(&self.pre_states.remove(&n).unwrap_or_default()));
        let (ran, written) = self.run_phase(n, section, main, &env, deadline);
        if let Some((phase, condition)) = post {
            let mut action_env = env[own..].to_vec();
            action_env.extend(state_env(&written.state));
            self.posts.push(Post { n, phase, condition: condition.to_owned(), action_env });
        }
        self.called(ran, written, env)
    }

    /// The `pre` of the steps' actions from repositories, before the first
    /// step: their definitions are fetched now.
    pub(crate) fn run_pres(&mut self, steps: &[Step]) {
        for (n, step) in steps.iter().enumerate() {
            let StepKind::Action(a) = &step.kind else { continue };
            let ActionSource::Git { reference, sha, path } = &a.source else { continue };
            if self.canceled {
                return;
            }
            let deadline = Deadline(step.timeout_secs.map(|t| Instant::now() + Duration::from_secs(t)));
            // one that can't be fetched or read says so when its step runs
            let Ok(found) = self.git(reference, Some(sha), path.as_deref(), deadline) else { continue };
            if let Err(ran) = self.pre(n, step, a, &found, deadline) {
                self.phase_ended(&format!("`Pre {}`", step.name), ran);
            }
        }
    }

    /// The `pre` of a step's action, if it has one and its `pre-if` holds;
    /// what it keeps is for its `main`.
    fn pre(
        &mut self,
        n: usize,
        step: &Step,
        a: &forgust_runner_protocol::job::Action,
        found: &Found,
        deadline: Deadline,
    ) -> Result<(), Ran> {
        let Def::Action(def) = &found.def else { return Ok(()) };
        let Some((pre, pre_if)) = def.runs.pre() else { return Ok(()) };
        let mut env = self.step_env(step).map_err(Ran::Invalid)?;
        if !self.holds(pre_if, &env).map_err(|e| Ran::Invalid(format!("`pre-if`: {e}")))? {
            return Ok(());
        }
        let given = self.with_inputs(a, &env).map_err(Ran::Invalid)?;
        let phase = match &def.runs {
            Runs::Node(js) => {
                let (node, _) = node_for(self.job.node.as_ref(), js.version).map_err(Ran::Invalid)?;
                self.leaf_inputs(found, &step.id, def, given, &mut env)?;
                Phase::Node { node, script: found.dir.join(pre) }
            }
            Runs::Docker(d) => {
                let run = self.docker_run(found, &step.id, def, d, given, &mut env)?;
                Phase::Container(ContainerRun { entrypoint: Some(pre.to_owned()), ..run })
            }
            Runs::Composite { .. } => return Ok(()),
        };
        let section = format!("pre_{n}");
        self.log(&section_start(&section, &format!("\x1b[36;1mPre {}\x1b[0m", step.name), false));
        let (ran, mut written) = self.run_phase(n, &section, phase, &env, deadline);
        self.pre_states.insert(n, std::mem::take(&mut written.state));
        self.apply(written);
        self.out.log(section_end(&section).as_bytes());
        match ran {
            Ran::Exit(0) => Ok(()),
            other => Err(other),
        }
    }

    /// The kept `post`, the last first, each when its `post-if` holds, with
    /// the job's environment as it is now and its step's whole timeout. One
    /// that fails fails the job (unless its step continues on error) once the
    /// job's caches and artifacts are saved: on GitHub, those uploads are
    /// steps, done by then.
    pub(crate) fn run_posts(&mut self, steps: &[Step]) {
        for (k, post) in std::mem::take(&mut self.posts).into_iter().rev().enumerate() {
            let Some(step) = steps.get(post.n) else { continue };
            let what = format!("`Post {}`", step.name);
            let env = self.step_env(step).map(|mut env| {
                env.extend(post.action_env.iter().cloned());
                env
            });
            let ran = match env.and_then(|env| self.holds(&post.condition, &env).map(|holds| (holds, env))) {
                Ok((false, _)) => continue,
                Err(e) => Ran::Invalid(format!("`post-if`: {e}")),
                Ok((true, env)) => {
                    let section = format!("post_{k}");
                    self.log(&section_start(&section, &format!("\x1b[36;1mPost {}\x1b[0m", step.name), false));
                    let deadline = Deadline(step.timeout_secs.map(|t| Instant::now() + Duration::from_secs(t)));
                    let (ran, written) = self.run_phase(post.n, &section, post.phase, &env, deadline);
                    self.apply(written);
                    self.out.log(section_end(&section).as_bytes());
                    ran
                }
            };
            if let (Outcome::Failed, code) = self.ended(&what, ran)
                && !step.continue_on_error
                && self.posts_failed.is_none()
            {
                self.posts_failed = Some(code);
            }
        }
    }

    /// Whether a phase's condition (`pre-if`, `post-if`) holds.
    fn holds(&self, condition: &str, env: &[(String, String)]) -> Result<bool, String> {
        Gate::of(Some(condition), true)?.runs(&RunScope { agent: self, env })
    }

    /// How a `pre` or a `post` ended: one that failed is said, and fails the job.
    fn phase_ended(&mut self, what: &str, ran: Ran) {
        if let (Outcome::Failed, code) = self.ended(what, ran)
            && self.failed.is_none()
        {
            self.failed = Some(code);
        }
    }
}
