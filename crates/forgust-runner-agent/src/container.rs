//! Docker actions (ADR-0029 amendment 10): a container beside the job's,
//! which the runner starts when asked ([`FromAgent::Container`]) and whose
//! output it relays here, to be masked and read for workflow commands as a
//! script's is. Its image: a step's `uses: docker://` (pinned with the
//! pipeline), one in a composite action, or an `action.yml`'s (`docker://`,
//! or its Dockerfile, which the runner builds: from its own copy of a
//! repository's action, from the checkout for a local one).
//!
//! The container sees GitHub's layout: the workspace at `/github/workspace`
//! (its working directory), and in `/github` (the job's
//! [`agent::GITHUB_DIR`]) its `home`, the event (`workflow/event.json`), the
//! file variables and the step files. Paths in its variables are those it
//! sees; `PATH` and the steps' user's variables are left to its image.

use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use forgust_func::action::{Action, Docker, Image};
use forgust_func::refs::ActionRef;
use forgust_runner_protocol::agent::{self, ContainerImage, ContainerRun, FromAgent};

use crate::action::{Called, Deadline, Found, Origin};
use crate::commands::StepLog;
use crate::composite::input_var;
use crate::phases::Phase;
use crate::{Agent, Ev, KILL_GRACE, Ran, files};

/// After asking the runner to stop the container, how long its end may take.
const STOP_WAIT: Duration = Duration::from_secs(30);

/// The step files of containers, in [`agent::GITHUB_DIR`].
const FILE_COMMANDS: &str = "file_commands";

/// What the container doesn't get of the step's variables: its image has its own.
const LEFT_TO_THE_IMAGE: [&str; 5] = ["PATH", "USER", "LOGNAME", "RUNNER_TOOL_CACHE", "GITHUB_ACTION_PATH"];

impl Agent {
    /// A `uses: docker://` step, at the digest the pipeline pinned: its
    /// outputs are what it writes to `$GITHUB_OUTPUT`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn docker_step(
        &mut self,
        n: usize,
        section: &str,
        reference: &str,
        digest: &str,
        given: Vec<(String, String)>,
        env: Vec<(String, String)>,
        deadline: Deadline,
    ) -> (Ran, Vec<(String, String)>) {
        let Ok(ActionRef::Docker { image }) = ActionRef::parse(reference) else {
            return (Ran::Invalid(format!("`{reference}` isn't an image")), vec![]);
        };
        let digest = Some(digest.to_owned()).filter(|d| !d.is_empty());
        let (ran, written) = self.docker_uses(n, section, ContainerImage::Pull { image, digest }, given, env, deadline);
        (ran, self.apply(written).outputs)
    }

    /// A `uses: docker://`: `with.entrypoint` and `with.args` (split as
    /// GitHub splits them) say what the container runs, the other inputs
    /// are `INPUT_*`. How it ended, and what it wrote.
    pub(crate) fn docker_uses(
        &mut self,
        n: usize,
        section: &str,
        image: ContainerImage,
        given: Vec<(String, String)>,
        mut env: Vec<(String, String)>,
        deadline: Deadline,
    ) -> (Ran, files::Written) {
        let mut run = ContainerRun::of(image);
        for (k, v) in given {
            match k.as_str() {
                "entrypoint" => run.entrypoint = Some(v).filter(|v| !v.is_empty()),
                "args" => run.args = split_args(&v),
                _ => env.push((input_var(&k), v)),
            }
        }
        self.run_container(n, section, run, &env, deadline)
    }

    /// Run a Docker action (`runs.using: docker`) with the inputs its caller
    /// gave: its outputs, and the variables it set for the next steps. Its
    /// `post-entrypoint` is kept for after the job's steps.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn docker_action(
        &mut self,
        n: usize,
        section: &str,
        id: &str,
        found: &Found,
        a: &Action,
        d: &Docker,
        given: Vec<(String, String)>,
        mut env: Vec<(String, String)>,
        deadline: Deadline,
    ) -> Result<Called, Ran> {
        let own = env.len();
        let run = self.docker_run(found, id, a, d, given, &mut env)?;
        let post =
            d.post.as_ref().map(|p| (Phase::Container(ContainerRun { entrypoint: Some(p.clone()), ..run.clone() }), d.post_if.as_str()));
        self.run_main(n, section, Phase::Container(run), post, env, own, deadline)
    }

    /// What a Docker action's container runs: its `args` and `env`
    /// evaluated with the inputs its caller gave, which `env` gets (as
    /// `INPUT_*`), with its `env`.
    pub(crate) fn docker_run(
        &mut self,
        found: &Found,
        id: &str,
        a: &Action,
        d: &Docker,
        given: Vec<(String, String)>,
        env: &mut Vec<(String, String)>,
    ) -> Result<ContainerRun, Ran> {
        let inputs = self.leaf_inputs(found, id, a, given, env)?;
        let texts = d.args.iter().chain(d.env.iter().map(|(_, v)| v)).map(String::as_str);
        let mut args =
            self.action_texts(found, id, inputs, env, texts).map_err(|e| Ran::Invalid(format!("the action's `args` or `env`: {e}")))?;
        let values = args.split_off(d.args.len());
        env.extend(d.env.iter().map(|(k, _)| k.clone()).zip(values));
        Ok(ContainerRun { entrypoint: d.entrypoint.clone(), args, ..ContainerRun::of(action_image(found, &d.image)?) })
    }

    /// Run a container with step files of its own, `env` as it sees it: how
    /// it ended, and what it wrote, to apply (its summary is shown already).
    pub(crate) fn run_container(
        &mut self,
        n: usize,
        section: &str,
        run: ContainerRun,
        env: &[(String, String)],
        deadline: Deadline,
    ) -> (Ran, files::Written) {
        let Some(dir) = self.job.github_dir.clone().map(PathBuf::from) else {
            let why = "this runner can't run Docker actions: they need its Docker executor";
            return (Ran::Invalid(why.into()), files::Written::default());
        };
        let moves = self.github_moves(&dir);
        if let Err(e) = self.github_layout(&dir, &moves) {
            return (Ran::Invalid(format!("can't prepare its container's files: {e}")), files::Written::default());
        }
        let made = files::StepFiles::create_open(&dir.join(FILE_COMMANDS), self.next_files(n), self.owner());
        self.with_files(made, section, env, |agent, env| {
            let env = container_env(&moves, env);
            agent.container(ContainerRun { env, ..run }, section, deadline)
        })
    }

    /// Where paths of the job's container are in the action's, the most
    /// precise first: the event's file, the file variables' folder, the
    /// `/github` folder (`dir`), the workspace.
    fn github_moves(&self, dir: &Path) -> Vec<(String, String)> {
        let github = agent::CONTAINER_GITHUB;
        let mut moves = vec![];
        if self.job.env.iter().rev().find(|e| e.name == "GITHUB_EVENT_PATH").is_some_and(|e| e.file) {
            moves.push((crate::variable_file("GITHUB_EVENT_PATH").display().to_string(), format!("{github}/workflow/event.json")));
        }
        moves.push((crate::variables_dir().display().to_string(), format!("{github}/variables")));
        moves.push((dir.display().to_string(), github.to_owned()));
        moves.push((self.job.workspace.clone(), agent::CONTAINER_WORKSPACE.to_owned()));
        moves
    }

    /// GitHub's folders in `dir`, made once: `home` and `runner_temp` for
    /// whoever the container runs as, and the file variables (the event's
    /// too) where `moves` puts them.
    fn github_layout(&mut self, dir: &Path, moves: &[(String, String)]) -> std::io::Result<()> {
        if self.github_ready {
            return Ok(());
        }
        let mode = |p: &Path, mode: u32| -> std::io::Result<()> {
            std::fs::DirBuilder::new().recursive(true).mode(mode).create(p)?;
            // whatever the umask
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
        };
        for (name, m) in [("home", 0o777), ("runner_temp", 0o1777), ("workflow", 0o755), ("variables", 0o711)] {
            mode(&dir.join(name), m)?;
        }
        let in_dir = format!("{}/", agent::CONTAINER_GITHUB);
        for (path, content) in &self.files {
            let seen = relocated(&path.display().to_string(), moves);
            let Some(to) = seen.as_deref().and_then(|p| p.strip_prefix(&in_dir)).map(|rest| dir.join(rest)) else { continue };
            std::fs::write(&to, content)?;
            // the container's user may be any: the job's own values, for its own action
            std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o644))?;
        }
        self.github_ready = true;
        Ok(())
    }

    /// Ask the runner for the container and relay what it prints to the
    /// log, until it ended: its exit code. A timeout or a cancel stops it.
    fn container(&mut self, mut run: ContainerRun, section: &str, deadline: Deadline) -> Ran {
        self.containers += 1;
        let id = self.containers;
        run.id = id;
        let mut log = StepLog::new(self.secrets.clone(), section.to_owned(), true);
        let added = log.added();
        self.out.event(&FromAgent::Container(Box::new(run)));
        // this container's: the job may have been canceled before it started
        let (mut timed_out, mut canceled) = (false, false);
        let mut stopping: Option<Instant> = None;
        let ended = loop {
            let wake = [deadline.0.filter(|_| !timed_out), stopping.map(|s| s + STOP_WAIT)].into_iter().flatten().min();
            let ev = match wake {
                Some(w) => self.rx.recv_timeout(w.saturating_duration_since(Instant::now())),
                None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match ev {
                Ok(Ev::Output(of, bytes)) if of == id => self.out.log(&log.push(&bytes)),
                Ok(Ev::ContainerEnded(of, code)) if of == id => break Some(code),
                Ok(Ev::Cancel) if !self.canceled => {
                    self.canceled = true;
                    canceled = true;
                    stopping.get_or_insert_with(|| self.stop_container(id));
                }
                Ok(Ev::Fetched(_)) => self.stray_fetches = self.stray_fetches.saturating_sub(1),
                // what comes late of a container given up on, too
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                // the runner is gone
                Err(RecvTimeoutError::Disconnected) => break None,
            }
            let now = Instant::now();
            if !timed_out && deadline.0.is_some_and(|d| now >= d) {
                timed_out = true;
                stopping.get_or_insert_with(|| self.stop_container(id));
            }
            if stopping.is_some_and(|s| now >= s + STOP_WAIT) {
                break None;
            }
        };
        self.out.log(&log.finish());
        for v in added.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            self.secrets.add(v);
        }
        match ended {
            _ if timed_out => Ran::TimedOut,
            _ if canceled => Ran::Canceled,
            Some(Some(code)) => Ran::Exit(code),
            Some(None) => Ran::Invalid("its container couldn't run (see above)".into()),
            None => Ran::Invalid(format!("its container didn't stop within {}s of being asked", (KILL_GRACE + STOP_WAIT).as_secs())),
        }
    }

    /// Ask the runner to stop container `id`: when that was.
    fn stop_container(&self, id: u32) -> Instant {
        self.out.event(&FromAgent::StopContainer { id });
        Instant::now()
    }
}

/// The step's variables as the container sees them: paths of the job's
/// container that it has too become its own (`moves`), the rest it doesn't
/// get (its image's `PATH`…).
fn container_env(moves: &[(String, String)], env: &[(String, String)]) -> Vec<(String, String)> {
    let github = agent::CONTAINER_GITHUB;
    let mut out: Vec<(String, String)> = env
        .iter()
        .filter(|(k, _)| !LEFT_TO_THE_IMAGE.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), relocated(v, moves).unwrap_or_else(|| v.clone())))
        .collect();
    out.push(("HOME".into(), format!("{github}/home")));
    out.push(("RUNNER_TEMP".into(), format!("{github}/runner_temp")));
    // a later one wins, as for the job's variables: keep the last of each
    let mut seen = std::collections::HashSet::new();
    let mut kept: Vec<(String, String)> = out.into_iter().rev().filter(|(k, _)| seen.insert(k.clone())).collect();
    kept.reverse();
    kept
}

/// What the runner runs a Docker action's container of: its `docker://`
/// image, or its Dockerfile, built from where the action came from.
fn action_image(found: &Found, image: &Image) -> Result<ContainerImage, Ran> {
    let dockerfile = match image {
        Image::Pull(i) => return Ok(ContainerImage::Image { image: i.clone() }),
        Image::Dockerfile(p) => p,
    };
    // the action's folder in its repository, or in the workspace
    let folder = match (found.dir.canonicalize(), found.root.canonicalize()) {
        (Ok(dir), Ok(root)) => dir.strip_prefix(&root).map(Path::to_path_buf).ok(),
        _ => None,
    };
    let folder = folder.ok_or_else(|| Ran::Invalid(format!("can't tell where {} is", found.dir.display())))?;
    let path: PathBuf = folder.join(dockerfile).components().collect();
    let dockerfile = path.to_string_lossy().into_owned();
    match &found.origin {
        Origin::Git(commit) => Ok(ContainerImage::Build { commit: commit.clone(), dockerfile }),
        Origin::Workspace => Ok(ContainerImage::BuildLocal { dockerfile }),
        Origin::Image => Err(Ran::Invalid("a Docker action from an OCI image can't build its Dockerfile: use `image: docker://…`".into())),
    }
}

/// `v`, a path of the job's container, where the action's container has it.
fn relocated(v: &str, moves: &[(String, String)]) -> Option<String> {
    moves.iter().find_map(|(from, to)| moved(v, from, to))
}

/// `v` with `from` (a folder) at its start replaced by `to`.
fn moved(v: &str, from: &str, to: &str) -> Option<String> {
    let rest = v.strip_prefix(from)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{to}{rest}"))
}

/// `with.args` of a `docker://` step as arguments, as GitHub's runner splits
/// them: on whitespace, except inside double quotes (`\"` is a quote).
pub(crate) fn split_args(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let (mut quoted, mut started) = (false, false);
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
                started = true;
            }
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_split_as_on_github() {
        assert_eq!(split_args("  -c   'echo hi'  "), ["-c", "'echo", "hi'"]);
        assert_eq!(split_args(r#"-c "echo \"hi there\"" """#), ["-c", r#"echo "hi there""#, ""]);
        assert_eq!(split_args("a\tb\nc"), ["a", "b", "c"]);
        assert!(split_args("   ").is_empty());
    }

    #[test]
    fn paths_move_by_whole_folders() {
        assert_eq!(moved("/workspace/src", "/workspace", "/github/workspace").as_deref(), Some("/github/workspace/src"));
        assert_eq!(moved("/workspace", "/workspace", "/github/workspace").as_deref(), Some("/github/workspace"));
        assert_eq!(moved("/workspaces", "/workspace", "/github/workspace"), None);
    }
}
