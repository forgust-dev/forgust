//! JavaScript actions (`runs.using: node24`, `node20`…; ADR-0029 amendment
//! 9): the runner's Node, where the job says it is, runs their scripts as the steps'
//! user, in the workspace, with what a composite action's steps get:
//! `INPUT_<NAME>`, the `GITHUB_*` variables and files, workflow commands.
//! Their outputs are what they write to `$GITHUB_OUTPUT`.
//!
//! One Node runs them all: an action written for an older Node runs on it,
//! as on GitHub's runners; one for a newer Node is refused. The image's C
//! library picks the build ([`build_for`]).
//!
//! Their `pre` and `post`: [`crate::phases`].

use std::path::{Path, PathBuf};
use std::process::Command;

use forgust_func::action::{Action, Node};
use forgust_runner_protocol::agent::AgentNode;

use crate::action::{Called, Deadline, Found};
use crate::phases::Phase;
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
    let there = |loaders: [&str; 2]| loaders.iter().any(|p| Path::new(p).exists());
    let bin = build_for(Path::new(&node.dir), there(MUSL_LOADERS), there(GLIBC_LOADERS))?;
    Ok((bin, warning))
}

/// The build in `dir` for an image with these C libraries: musl's, else
/// glibc's. A host that builds for musl has both loaders, and its runner the
/// glibc build alone.
fn build_for(dir: &Path, musl: bool, glibc: bool) -> Result<PathBuf, String> {
    let runs: Vec<&str> = [("musl", musl), ("glibc", glibc)].into_iter().filter_map(|(build, runs)| runs.then_some(build)).collect();
    let Some(first) = runs.first() else {
        return Err(
            "the job's image has no C library Node runs on (glibc or musl): use an image with one, such as debian, ubuntu or alpine".into(),
        );
    };
    let mut bins = runs.iter().map(|build| dir.join(build).join("bin/node"));
    bins.find(|bin| bin.is_file()).ok_or_else(|| format!("this runner's Node has no {first} build"))
}

impl Agent {
    /// Run a JavaScript action's `main` with the inputs its caller gave: its
    /// outputs, and the variables it set for the next steps.
    #[expect(clippy::too_many_arguments)]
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
        let own = env.len();
        self.leaf_inputs(found, id, a, given, &mut env)?;
        let post = js.post.as_ref().map(|p| (Phase::Node { node: node.clone(), script: found.dir.join(p) }, js.post_if.as_str()));
        self.run_main(n, section, Phase::Node { node, script: found.dir.join(&js.main) }, post, env, own, deadline)
    }

    /// Run `script` with Node, in the workspace, with step files of its own:
    /// how it ended, and what it wrote.
    pub(crate) fn run_node(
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A host that builds for musl has its loader beside glibc's: the
    /// glibc Node alone, what a host's runner has, runs there too.
    #[test]
    fn the_build_is_one_the_image_runs_and_the_runner_has() {
        let dir = tempfile::tempdir().unwrap();
        let put = |build: &str| {
            let bin = dir.path().join(build).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("node"), "").unwrap();
            Ok(bin.join("node"))
        };
        let glibc = put("glibc");
        assert_eq!(build_for(dir.path(), false, true), glibc);
        assert_eq!(build_for(dir.path(), true, true), glibc);
        assert_eq!(build_for(dir.path(), true, false), Err("this runner's Node has no musl build".into()));
        // both there, as in the runner's image: musl's first
        let musl = put("musl");
        assert_eq!(build_for(dir.path(), true, true), musl);
        assert!(build_for(dir.path(), false, false).unwrap_err().contains("no C library"));
    }
}
