//! JavaScript actions (`runs.using: node24`, `node20`…; ADR-0029 amendment
//! 9): the runner's Node, where the job says it is, runs their scripts as the steps'
//! user, in the workspace, with what a composite action's steps get:
//! `INPUT_<NAME>`, the `GITHUB_*` variables and files, workflow commands.
//! Their outputs are what they write to `$GITHUB_OUTPUT`.
//!
//! One Node runs them all: an action written for an older Node runs on it,
//! as on GitHub's runners; one for a newer Node is refused. The image's C
//! library picks the build: musl when it has musl's loader, glibc otherwise.
//!
//! `pre` and `post`, GitHub's way: a step's action from a repository runs
//! its `pre` before the job's first step (a local one can't: the checkout
//! isn't there yet), every action whose `main` ran (nested ones too) runs its
//! `post` after the job's steps, the last first, before caches are saved and
//! artifacts uploaded. Each when its `pre-if` / `post-if` holds (`always()`
//! by default). What a phase writes to `$GITHUB_STATE` the later ones read
//! as `STATE_<NAME>`. A failing `pre` or `post` fails the job.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use forgust_func::action::{Action, Node, Runs};
use forgust_runner_protocol::agent::AgentNode;
use forgust_runner_protocol::job::{ActionSource, Step, StepKind};
use forgust_runner_protocol::message::Outcome;
use serde_json::Value;

use crate::action::{Called, Deadline, Def, Found};
use crate::composite::input_var;
use crate::step::Gate;
use crate::{Agent, Ran, RunScope, files, section_end, section_start};

/// A JavaScript action's `post`, kept when its `main` ran.
pub(crate) struct Post {
    /// Its step's number: the log names it after the step, and the step's
    /// `env:`, timeout and `continue-on-error` count.
    n: usize,
    node: PathBuf,
    script: PathBuf,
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

/// The oldest Node an action may be written for without a warning: older
/// ones run, as on GitHub, but may not work.
const OLDEST_QUIET: u32 = 20;

/// musl's loader, in an image of that C library.
const MUSL_LOADERS: [&str; 2] = ["/lib/ld-musl-x86_64.so.1", "/lib/ld-musl-aarch64.so.1"];
/// glibc's, for the architectures Node is built for.
const GLIBC_LOADERS: [&str; 2] = ["/lib64/ld-linux-x86-64.so.2", "/lib/ld-linux-aarch64.so.1"];

/// The Node binary of the runner's `node` for an action written for Node
/// `wanted`, and a warning to show; or why there's none.
pub(crate) fn node_for(node: Option<&AgentNode>, wanted: u32) -> Result<(PathBuf, Option<String>), String> {
    let node =
        node.ok_or("this runner has no Node for JavaScript actions: run the forgust-runner image, or set `node_dir` in its config")?;
    let major: u32 =
        node.version.split('.').next().and_then(|m| m.parse().ok()).ok_or_else(|| format!("the runner's Node says `{}`", node.version))?;
    if wanted > major {
        return Err(format!("the action is written for Node {wanted}: this runner runs JavaScript actions on Node {major}"));
    }
    let warning =
        (wanted < OLDEST_QUIET).then(|| format!("The action is written for Node {wanted}: it runs on Node {major}, as on GitHub"));
    let exists = |p: &str| Path::new(p).exists();
    let build = if MUSL_LOADERS.iter().any(|p| exists(p)) {
        "musl"
    } else if GLIBC_LOADERS.iter().any(|p| exists(p)) {
        "glibc"
    } else {
        return Err(
            "the job's image has no C library Node runs on (glibc or musl): use an image with one, such as debian, ubuntu or alpine".into(),
        );
    };
    let bin = Path::new(&node.dir).join(build).join("bin/node");
    if !bin.is_file() {
        return Err(format!("this runner's Node has no {build} build"));
    }
    Ok((bin, warning))
}

impl Agent {
    /// Run a JavaScript action's `main` with the inputs its caller gave: its
    /// outputs, and the variables it set for the next steps.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn javascript(
        &mut self,
        n: usize,
        section: &str,
        id: &str,
        found: &Found,
        a: &Action,
        js: &Node,
        given: Vec<(String, String)>,
        mut env: Vec<(String, String)>,
        deadline: Deadline,
    ) -> Result<Called, Ran> {
        let (node, warning) = node_for(self.job.node.as_ref(), js.version).map_err(Ran::Invalid)?;
        if let Some(w) = warning {
            self.line(&format!("\x1b[33;1m{w}\x1b[0m"));
        }
        // an input it doesn't declare reaches it all the same, as on GitHub (after a warning)
        let undeclared: Vec<(String, String)> = given
            .iter()
            .filter(|(k, _)| !a.inputs.iter().any(|i| i.name.eq_ignore_ascii_case(k)))
            .map(|(k, v)| (input_var(k), v.clone()))
            .collect();
        let own = env.len();
        self.action_inputs(found, id, a, given, &mut env)?;
        env.extend(undeclared);
        // what the `pre` of the step's own action kept (a nested action has none)
        env.extend(state_env(&self.pre_states.remove(&n).unwrap_or_default()));
        let (ran, written) = self.run_node(n, section, &node, &found.dir.join(&js.main), &env, deadline);
        if let Some(post) = &js.post {
            let mut action_env = env[own..].to_vec();
            action_env.extend(state_env(&written.state));
            self.posts.push(Post { n, node: node.clone(), script: found.dir.join(post), condition: js.post_if.clone(), action_env });
        }
        let mut exported = vec![];
        let outputs = self.absorb(written, &mut env, &mut exported);
        match ran {
            Ran::Exit(0) => Ok((outputs.into_iter().map(|(k, v)| (k, Value::String(v))).collect(), exported)),
            other => Err(other),
        }
    }

    /// Run `script` with Node, in the workspace, with step files of its own:
    /// how it ended, and what it wrote.
    fn run_node(
        &mut self,
        n: usize,
        section: &str,
        node: &Path,
        script: &Path,
        env: &[(String, String)],
        deadline: Deadline,
    ) -> (Ran, files::Written) {
        let files = self.next_files(n);
        self.with_step_files(files, section, env, |agent, env| {
            let mut cmd = Command::new(node);
            cmd.arg(script).current_dir(&agent.job.workspace).envs(env.iter().cloned());
            agent.spawn(cmd, deadline.left(), section, true)
        })
    }
}

impl Agent {
    /// The `pre` of the steps' JavaScript actions from repositories, before
    /// the first step: their definitions are fetched now.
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

    /// The `pre` of a step's action, if it's a JavaScript action with one and
    /// its `pre-if` holds; what it keeps is for its `main`.
    fn pre(
        &mut self,
        n: usize,
        step: &Step,
        a: &forgust_runner_protocol::job::Action,
        found: &Found,
        deadline: Deadline,
    ) -> Result<(), Ran> {
        let Def::Action(def) = &found.def else { return Ok(()) };
        let Runs::Node(js) = &def.runs else { return Ok(()) };
        let Some(pre) = &js.pre else { return Ok(()) };
        let mut env = self.step_env(step).map_err(Ran::Invalid)?;
        if !self.holds(&js.pre_if, &env).map_err(|e| Ran::Invalid(format!("`pre-if`: {e}")))? {
            return Ok(());
        }
        let (node, _) = node_for(self.job.node.as_ref(), js.version).map_err(Ran::Invalid)?;
        let given = self.with_inputs(a, &env).map_err(Ran::Invalid)?;
        self.action_inputs(found, &step.id, def, given, &mut env)?;
        let section = format!("pre_{n}");
        self.log(&section_start(&section, &format!("\x1b[36;1mPre {}\x1b[0m", step.name), false));
        let (ran, mut written) = self.run_node(n, &section, &node, &found.dir.join(pre), &env, deadline);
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
                    let (ran, written) = self.run_node(post.n, &section, &post.node, &post.script, &env, deadline);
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
