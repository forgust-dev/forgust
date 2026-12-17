//! JavaScript actions (`runs.using: node24`, `node20`…; ADR-0029 amendment
//! 9): the runner's Node, where the job says it is, runs their scripts as the steps'
//! user, in the workspace, with what a composite action's steps get:
//! `INPUT_<NAME>`, the `GITHUB_*` variables and files, workflow commands.
//! Their outputs are what they write to `$GITHUB_OUTPUT`.
//!
//! One Node runs them all: an action written for an older Node runs on it,
//! as on GitHub's runners; one for a newer Node is refused. The image's C
//! library picks the build: musl when it has musl's loader, glibc otherwise.

use std::path::{Path, PathBuf};
use std::process::Command;

use forgust_func::action::{Action, Node};
use forgust_runner_protocol::agent::AgentNode;
use serde_json::Value;

use crate::action::{Called, Deadline, Found};
use crate::composite::input_var;
use crate::{Agent, Ran, files};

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
        self.action_inputs(found, id, a, given, &mut env)?;
        env.extend(undeclared);
        let (ran, written) = self.run_node(n, section, &node, &found.dir.join(&js.main), &env, deadline);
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
