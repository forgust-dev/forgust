//! Action steps: a function (GitLab's `func.yml`, [`forgust_func`]) or a
//! GitHub action (`action.yml`, run by [`crate::composite`]) in the job's
//! environment, from the checkout, from an OCI image or a git repository
//! the runner fetches (unpacked under the temporary folder, one folder per
//! digest or commit).
//!
//! A function either starts a program (`exec`, no shell) or runs steps
//! (`run`): scripts, and other functions, called by reference. Its strings
//! are evaluated here with GitLab's context: `inputs`, `vars`, `env`,
//! `steps` (its own steps), `func_dir`, `work_dir`, `output_file`,
//! `export_file`, plus what a workflow step reads (`secrets`, `job`…).
//! Outputs and exports are JSON lines (`{"name": …, "value": …}`) written to
//! `output_file` and `export_file`; exports become variables of every later
//! step, as `$FORGUST_ENV` does.
//!
//! Values are JSON: an input of type `struct` reads as `inputs.cfg.key`;
//! where text is expected, an array or a struct is its JSON.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use forgust_expr::{EvalError, Expr, Part, Scope, Val};
use forgust_func::action::Runs;
use forgust_func::refs::ActionRef;
use forgust_func::{Body, Call, FuncRef, Function, Outputs};
use forgust_runner_protocol::agent::{FetchKind, FromAgent};
use forgust_runner_protocol::job::{Action, ActionSource, Shell};
use serde_json::Value;

use crate::{Agent, DataIn, Ev, Ran, RunScope, files};

/// Functions calling functions: deeper than this is a loop.
const MAX_DEPTH: usize = 8;

/// A function or an action found and read: where it is and what it says.
pub(crate) struct Found {
    /// `func_dir` (`github.action_path`): the folder of its definition.
    pub(crate) dir: PathBuf,
    /// What it can name by path, as `./other`: the checkout, or its image's files.
    pub(crate) root: PathBuf,
    pub(crate) def: Def,
    pub(crate) origin: Origin,
    /// `actions/github-script`: see [`crate::composite::NO_TOKEN`].
    pub(crate) github_script: bool,
}

/// Where a function or an action came from.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Origin {
    /// The checkout (`./path`).
    Workspace,
    /// An OCI image.
    Image,
    /// A git repository at that commit.
    Git(String),
}

pub(crate) enum Def {
    Function(Function),
    Action(forgust_func::action::Action),
}

/// Which definition a folder with both is read for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prefer {
    /// `func.yml`: a `uses:` of the workflow, a function's `func:`.
    Function,
    /// `action.yml`: a git repository's action, an action's `uses:`.
    Action,
}

/// What a call gives back: its outputs, and the variables it exported.
pub(crate) type Called = (Vec<(String, Value)>, Vec<(String, String)>);

/// What one function call has while it runs.
#[derive(Clone, Copy)]
struct Frame<'a> {
    dir: &'a Path,
    inputs: &'a [(String, Value)],
    /// Its steps' outputs, by name.
    steps: &'a HashMap<String, Vec<(String, Value)>>,
    work_dir: &'a Path,
    output_file: &'a Path,
    export_file: &'a Path,
}

/// The step's deadline, shared by everything the function starts.
#[derive(Clone, Copy)]
pub(crate) struct Deadline(pub(crate) Option<Instant>);

impl Deadline {
    pub(crate) fn left(self) -> Option<Duration> {
        self.0.map(|d| d.saturating_duration_since(Instant::now()))
    }
}

impl Agent {
    /// An action step: its outputs as `steps.<id>.outputs` reads them.
    pub(crate) fn action(
        &mut self,
        n: usize,
        section: &str,
        id: &str,
        a: &Action,
        env: Vec<(String, String)>,
        timeout: Option<Duration>,
    ) -> (Ran, Vec<(String, String)>) {
        let deadline = Deadline(timeout.map(|t| Instant::now() + t));
        let given = match self.with_inputs(a, &env) {
            Ok(given) => given,
            Err(e) => return (Ran::Invalid(e), vec![]),
        };
        let ws = PathBuf::from(&self.job.workspace);
        let found = match &a.source {
            ActionSource::Local { path } => self.local(&ws, &ws, &format!("./{path}"), Prefer::Function, Origin::Workspace),
            // not pinned yet: the runner does it (`forgust-runner exec`)
            ActionSource::Oci { reference, digest, file } => {
                self.oci(reference, Some(digest.as_str()).filter(|d| !d.is_empty()), file.as_deref(), deadline)
            }
            ActionSource::Git { reference, sha, path } => self.git(reference, Some(sha), path.as_deref(), deadline),
            ActionSource::Docker { reference, digest } => return self.docker_step(n, section, reference, digest, given, env, deadline),
        };
        let found = match found {
            Ok(f) => f,
            Err(ran) => return (ran, vec![]),
        };
        let given = given.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
        // what it exported is in the job's variables already
        match self.invoke(n, section, id, &found, given, env, deadline, 0) {
            Ok((outputs, _)) => (Ran::Exit(0), outputs.into_iter().map(|(k, v)| (k, text_of(&v))).collect()),
            Err(ran) => (ran, vec![]),
        }
    }

    /// A step's `with:`, its expressions evaluated against `env`.
    pub(crate) fn with_inputs(&self, a: &Action, env: &[(String, String)]) -> Result<Vec<(String, String)>, String> {
        a.with
            .iter()
            .map(|w| self.render(&w.value, env).map(|v| (w.name.clone(), v)).map_err(|e| format!("`with.{}`: {e}", w.name)))
            .collect()
    }

    /// Run a function or an action with the inputs its caller gave: its
    /// outputs, and what it exported. `id`: the step that runs it.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn invoke(
        &mut self,
        n: usize,
        section: &str,
        id: &str,
        found: &Found,
        given: Vec<(String, Value)>,
        env: Vec<(String, String)>,
        deadline: Deadline,
        depth: usize,
    ) -> Result<Called, Ran> {
        if depth >= MAX_DEPTH {
            return Err(Ran::Invalid(format!("functions and actions call each other more than {MAX_DEPTH} deep: a loop?")));
        }
        match &found.def {
            Def::Function(f) => self.call(n, section, found, f, given, env, deadline, depth),
            Def::Action(a) => {
                let given = given.into_iter().map(|(k, v)| (k, text_of(&v))).collect();
                match &a.runs {
                    Runs::Composite { steps, outputs } => {
                        self.composite(n, section, id, found, a, (steps, outputs), given, env, deadline, depth)
                    }
                    Runs::Node(js) => self.javascript(n, section, id, found, a, js, given, env, deadline),
                    Runs::Docker(d) => self.docker_action(n, section, id, found, a, d, given, env, deadline),
                }
            }
        }
    }

    /// Run a function with the inputs its caller gave: its outputs, and what it exported.
    #[expect(clippy::too_many_arguments)]
    fn call(
        &mut self,
        n: usize,
        section: &str,
        found: &Found,
        f: &Function,
        given: Vec<(String, Value)>,
        mut env: Vec<(String, String)>,
        deadline: Deadline,
        depth: usize,
    ) -> Result<Called, Ran> {
        let inputs = forgust_func::inputs(&f.inputs, given).map_err(Ran::Invalid)?;
        let step_files = files::StepFiles::create(&files::base_dir(), self.next_files(n), self.owner())
            .map_err(|e| Ran::Invalid(format!("can't make its output files: {e}")))?;
        let (output_file, export_file) = match (step_files.add("output_file"), step_files.add("export_file")) {
            (Ok(o), Ok(e)) => (o, e),
            (Err(e), _) | (_, Err(e)) => return Err(Ran::Invalid(format!("can't make its output files: {e}"))),
        };
        let ws = PathBuf::from(&self.job.workspace);
        let no_steps = HashMap::new();
        let base = Frame {
            dir: &found.dir,
            inputs: &inputs,
            steps: &no_steps,
            work_dir: &ws,
            output_file: &output_file,
            export_file: &export_file,
        };
        // its own variables win over everything else
        for (k, v) in &f.env {
            let v = self.text(v, &base, &env).map_err(|e| Ran::Invalid(format!("`env.{k}`: {e}")))?;
            env.push((k.clone(), v));
        }
        match &f.body {
            Body::Exec { command, work_dir } => {
                let dir = match work_dir {
                    Some(w) => PathBuf::from(self.text(w, &base, &env).map_err(|e| Ran::Invalid(format!("`exec.work_dir`: {e}")))?),
                    None => ws.clone(),
                };
                let fr = Frame { work_dir: &dir, ..base };
                let argv = command
                    .iter()
                    .enumerate()
                    .map(|(i, a)| self.text(a, &fr, &env).map_err(|e| Ran::Invalid(format!("`exec.command[{i}]`: {e}"))))
                    .collect::<Result<Vec<_>, _>>()?;
                let mut cmd = Command::new(&argv[0]);
                cmd.args(&argv[1..]).current_dir(&dir).envs(env.iter().map(|(k, v)| (k, v)));
                match self.spawn(cmd, deadline.left(), section, true) {
                    Ran::Exit(0) => {}
                    Ran::NotFound => {
                        self.line(&format!("\x1b[31;1m`{}` isn't there: the function's program wasn't found\x1b[0m", argv[0]));
                        return Err(Ran::NotFound);
                    }
                    other => return Err(other),
                }
                let exported = self.exports(&step_files, &mut env);
                let written = self.lines(&step_files, "output_file");
                let outputs = match &f.outputs {
                    Outputs::Declared(spec) => forgust_func::outputs(spec, written).map_err(Ran::Invalid)?,
                    // refused when read: a program has no steps to delegate to
                    Outputs::Delegate => vec![],
                };
                Ok((outputs, exported))
            }
            Body::Run { steps, outputs, delegate } => {
                let mut done: HashMap<String, Vec<(String, Value)>> = HashMap::new();
                let mut exported = vec![];
                for s in steps {
                    if self.canceled {
                        return Err(Ran::Canceled);
                    }
                    self.line(&format!("\x1b[36m▸ {}\x1b[0m", s.name));
                    let fr = Frame { steps: &done, ..base };
                    let mut step_env = env.clone();
                    for (k, v) in &s.env {
                        let v = self.text(v, &fr, &step_env).map_err(|e| Ran::Invalid(format!("`{}.env.{k}`: {e}", s.name)))?;
                        step_env.push((k.clone(), v));
                    }
                    let outs = match &s.call {
                        Call::Script(script) => {
                            let script =
                                self.text(script, &fr, &step_env).map_err(|e| Ran::Invalid(format!("`{}.script`: {e}", s.name)))?;
                            let shell = if in_path(&step_env, "bash") { Shell::Bash } else { Shell::Sh };
                            match self.script(n, section, &script, &shell, &ws, &step_env, deadline.left()) {
                                Ran::Exit(0) => vec![],
                                other => return Err(other),
                            }
                        }
                        Call::Func(reference) => {
                            let given = s
                                .inputs
                                .iter()
                                .map(|(k, v)| self.value(v, &fr, &step_env).map(|v| (k.clone(), v)))
                                .collect::<Result<Vec<_>, _>>()
                                .map_err(|e| Ran::Invalid(format!("`{}.inputs`: {e}", s.name)))?;
                            let inner = self.resolve(found, reference, deadline);
                            let (outs, inner_exported) =
                                self.run_uses(n, section, &s.name, &s.name, inner, given, step_env, deadline, depth + 1)?;
                            // what the function it called exported, this one's next steps see too
                            env.extend(inner_exported.iter().cloned());
                            exported.extend(inner_exported);
                            outs
                        }
                    };
                    // what earlier steps exported, the next ones see
                    exported.extend(self.exports(&step_files, &mut env));
                    done.insert(s.name.clone(), outs);
                }
                let outputs = match (&f.outputs, delegate) {
                    (Outputs::Delegate, Some(d)) => done.remove(d).unwrap_or_default(),
                    (Outputs::Declared(spec), _) => {
                        let fr = Frame { steps: &done, ..base };
                        let written = outputs
                            .iter()
                            .map(|(k, v)| self.value(v, &fr, &env).map(|v| (k.clone(), v)))
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(|e| Ran::Invalid(format!("`outputs`: {e}")))?;
                        forgust_func::outputs(spec, written).map_err(Ran::Invalid)?
                    }
                    (Outputs::Delegate, None) => vec![],
                };
                Ok((outputs, exported))
            }
        }
    }

    /// Step-files numbers for functions' files, apart from the steps' own.
    pub(crate) fn next_files(&mut self, n: usize) -> usize {
        self.files_seq += 1;
        (n + 1) * 1_000_000 + self.files_seq
    }

    /// The JSON lines a function wrote to one of its files.
    fn lines(&self, step_files: &files::StepFiles, file: &str) -> Vec<(String, Value)> {
        match step_files.read_file(file) {
            Ok((text, cut)) => {
                if cut {
                    self.line(&format!("\x1b[33;1m`{file}` is too large: the rest is ignored\x1b[0m"));
                }
                let (values, problems) = forgust_func::read_lines(&text);
                for p in problems {
                    self.line(&format!("\x1b[33;1m`{file}`, {p}\x1b[0m"));
                }
                values
            }
            Err(e) => {
                self.line(&format!("\x1b[33;1mCan't read `{file}`: {e}\x1b[0m"));
                vec![]
            }
        }
    }

    /// Variables a function exported: for every later step, and the rest of
    /// this function. Those it took.
    fn exports(&mut self, step_files: &files::StepFiles, env: &mut Vec<(String, String)>) -> Vec<(String, String)> {
        let mut taken = vec![];
        for (k, v) in self.lines(step_files, "export_file") {
            let value = match v {
                Value::String(s) => s,
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => {
                    self.line(&format!("\x1b[33;1m`{k}`: only strings, numbers and booleans can be exported\x1b[0m"));
                    continue;
                }
            };
            if !files::is_var_name(&k) || value.contains('\0') {
                self.line(&format!("\x1b[33;1m`{k}` can't be exported as a variable\x1b[0m"));
                continue;
            }
            self.set_env(k.clone(), value.clone());
            env.push((k.clone(), value.clone()));
            taken.push((k, value));
        }
        // read once: the next step starts with an empty file
        if let Err(e) = step_files.add("export_file") {
            self.line(&format!("\x1b[33;1mCan't empty `export_file`: {e}\x1b[0m"));
        }
        taken
    }

    /// The function a `func:` of `caller` names.
    fn resolve(&mut self, caller: &Found, reference: &str, deadline: Deadline) -> Result<Found, Ran> {
        match FuncRef::parse(reference).map_err(Ran::Invalid)? {
            FuncRef::Local { path } => self.local(&caller.root, &caller.dir, &path, Prefer::Function, caller.origin.clone()),
            FuncRef::Oci { image, file } => self.oci_ref(&image, file.as_deref(), deadline),
        }
    }

    /// A function of an OCI image named by a reference (pinned when it has a digest).
    pub(crate) fn oci_ref(&mut self, image: &str, file: Option<&str>, deadline: Deadline) -> Result<Found, Ran> {
        let digest = image.split_once('@').map(|(_, d)| d.to_owned());
        self.oci(image, digest.as_deref(), file, deadline)
    }

    /// A function of an OCI image: `file` in it, or its `func.yml`.
    fn oci(&mut self, reference: &str, digest: Option<&str>, file: Option<&str>, deadline: Deadline) -> Result<Found, Ran> {
        let (dir, _) = self.fetch(reference, digest, deadline, FetchKind::Oci)?;
        self.read_def(&dir, &dir, file, Prefer::Function, Origin::Image)
    }

    /// An action of a git repository at a commit (asked of the runner, which
    /// has the server pin it when `sha` is None): `path` in it, or its root.
    pub(crate) fn git(&mut self, reference: &str, sha: Option<&str>, path: Option<&str>, deadline: Deadline) -> Result<Found, Ran> {
        if let Some(p) = path
            && (p.starts_with('/') || p.split('/').any(|seg| seg.is_empty() || seg == "." || seg == ".."))
        {
            return Err(Ran::Invalid(format!("`{reference}`: `{p}` isn't a folder of the repository")));
        }
        let (repo, commit) = self.fetch(reference, sha.filter(|s| !s.is_empty()), deadline, FetchKind::Git)?;
        let dir = path.map_or_else(|| repo.clone(), |p| repo.join(p));
        if !dir.is_dir() {
            return Err(Ran::Invalid(format!("`{reference}`: no folder `{}` in the repository", path.unwrap_or("."))));
        }
        let found = self.read_def(&repo, &dir, None, Prefer::Action, Origin::Git(commit))?;
        Ok(Found { github_script: ActionRef::parse(reference).is_ok_and(|r| r.is_github_script()), ..found })
    }

    /// A function or an action on this file system, inside `root`: a folder
    /// with a `func.yml` or an `action.yml`, or the definition file itself.
    pub(crate) fn local(&self, root: &Path, from: &Path, path: &str, prefer: Prefer, origin: Origin) -> Result<Found, Ran> {
        let no_such = || Ran::Invalid(format!("`{path}`: no such folder"));
        let p = if path.starts_with('/') { PathBuf::from(path) } else { from.join(path) };
        // links followed, it must still be inside: nothing else is read for a step
        let p = p.canonicalize().map_err(|_| no_such())?;
        if !p.starts_with(root.canonicalize().map_err(|_| no_such())?) {
            return Err(Ran::Invalid(format!("`{path}` is outside {}", root.display())));
        }
        let is_file = p.extension().is_some_and(|e| e == "yml" || e == "yaml") && p.is_file();
        if is_file {
            let dir = p.parent().map_or_else(|| PathBuf::from("/"), Path::to_path_buf);
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
            return self.read_def(root, &dir, name.as_deref(), prefer, origin);
        }
        if !p.is_dir() {
            return Err(no_such());
        }
        self.read_def(root, &p, None, prefer, origin)
    }

    /// Read the definition in `dir` (inside `root`): `file`, or `func.yml`
    /// (`step.yml`) or `action.yml` (`action.yaml`), the one `prefer` names
    /// first. A plain file, not a link, inside `root`: the agent may read
    /// more than the steps' user.
    fn read_def(&self, root: &Path, dir: &Path, file: Option<&str>, prefer: Prefer, origin: Origin) -> Result<Found, Ran> {
        use std::os::unix::fs::OpenOptionsExt;
        let functions = [forgust_func::FILE, forgust_func::OLD_FILE];
        let actions = forgust_func::action::FILES;
        let names: Vec<&str> = match prefer {
            Prefer::Function => functions.iter().chain(actions.iter()).copied().collect(),
            Prefer::Action => actions.iter().chain(functions.iter()).copied().collect(),
        };
        let path = match file {
            Some(f) => dir.join(f),
            None => names
                .iter()
                .map(|f| dir.join(f))
                .find(|p| std::fs::symlink_metadata(p).is_ok())
                .ok_or_else(|| Ran::Invalid(format!("no `{}` or `{}` in {}", forgust_func::FILE, actions[0], dir.display())))?,
        };
        let is_action = path.file_name().is_some_and(|n| actions.iter().any(|a| n == *a));
        let cant = |e: String| Ran::Invalid(format!("can't read {}: {e}", path.display()));
        // its folder may be a link (inside `root`); the file itself may not
        let inside = path
            .parent()
            .map(Path::canonicalize)
            .transpose()
            .map_err(|e| cant(e.to_string()))?
            .zip(root.canonicalize().ok())
            .is_some_and(|(parent, root)| parent.starts_with(root));
        if !inside {
            return Err(cant(format!("it is outside {}", root.display())));
        }
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(|e| cant(if e.raw_os_error() == Some(libc::ELOOP) { "it is a link".into() } else { e.to_string() }))?;
        if !f.metadata().map_err(|e| cant(e.to_string()))?.is_file() {
            return Err(cant("it isn't a file".into()));
        }
        let mut source = String::new();
        {
            use std::io::Read as _;
            f.take(forgust_func::MAX_BYTES as u64 + 1).read_to_string(&mut source).map_err(|e| cant(e.to_string()))?;
        }
        let def = if is_action {
            Def::Action(forgust_func::action::parse(&source).map_err(|e| Ran::Invalid(format!("{}: {e}", path.display())))?)
        } else {
            Def::Function(forgust_func::parse(&source).map_err(|e| Ran::Invalid(format!("{}: {e}", path.display())))?)
        };
        let dir = path.parent().map_or_else(|| dir.to_path_buf(), Path::to_path_buf);
        Ok(Found { dir, root: root.to_path_buf(), def, origin, github_script: false })
    }

    /// A function's folder from an OCI image, or an action's repository at a
    /// commit: asked of the runner, unpacked once per digest or commit,
    /// read-only for the steps' user, and its digest or commit. A reference
    /// pinned earlier in the job (by the pipeline or the runner) stays on that.
    fn fetch(&mut self, reference: &str, digest: Option<&str>, deadline: Deadline, kind: FetchKind) -> Result<(PathBuf, String), Ran> {
        let base = functions_base().map_err(|e| Ran::Invalid(format!("can't keep `{reference}`: {e}")))?;
        let (key, prefix) = match kind {
            FetchKind::Oci => (reference.to_owned(), ""),
            FetchKind::Git => (git_key(reference), "git-"),
        };
        let folder = |d: &str| format!("{prefix}{}", dir_name(d));
        let known = digest.map(str::to_owned).or_else(|| self.pinned.get(&key).cloned());
        if let Some(d) = &known {
            let dir = base.join(folder(d));
            if dir.join(DONE).exists() {
                return Ok((dir, d.clone()));
            }
        }
        // what an earlier fetch given up on still sends isn't this one's
        if !self.settle() {
            return Err(Ran::Invalid(format!("can't fetch `{reference}`: an earlier function is still being sent")));
        }
        let incoming = base.join(format!(".incoming-{}", self.next_files(0)));
        let _ = std::fs::remove_dir_all(&incoming);
        private_dir(&incoming).map_err(|e| Ran::Invalid(format!("can't make a folder for `{reference}`: {e}")))?;
        self.out.event(&FromAgent::Fetch { reference: reference.to_owned(), digest: known.clone(), kind });
        let kept = self.receive(reference, &incoming, deadline).and_then(|pinned| {
            let dir = base.join(folder(&pinned));
            if !dir.join(DONE).exists() {
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::write(incoming.join(DONE), b"")
                    .and_then(|()| std::fs::rename(&incoming, &dir))
                    .map_err(|e| Ran::Invalid(format!("can't keep `{reference}`: {e}")))?;
            }
            Ok((pinned, dir))
        });
        // gone once renamed; else what came, or part of it
        let _ = std::fs::remove_dir_all(&incoming);
        let (pinned, dir) = kept?;
        if known.is_none() {
            self.line(&format!("{reference} → {pinned}"));
            self.pinned.insert(key, pinned.clone());
        }
        Ok((dir, pinned))
    }

    /// The runner's answer to a fetch: the function's files into `into`
    /// (root's: the steps' user reads them), and its digest. Given up on (a
    /// cancel, the step's deadline), what the runner still sends of it is
    /// dropped later.
    fn receive(&mut self, reference: &str, into: &Path, deadline: Deadline) -> Result<String, Ran> {
        let mut input = DataIn::new(&self.rx, deadline.0);
        let unpacked = crate::transfer::unpack_function(into, &mut input);
        // the rest of the tar (its end padding), then the runner's answer
        let _ = std::io::copy(&mut input, &mut std::io::sink());
        // Err: why, and whether the runner's answer is still to come
        let answer = match (input.interrupted.take(), input.timed_out) {
            (Some(Ev::Fetched(d)), _) => Ok(d),
            (Some(Ev::Cancel), _) => Err((Ran::Canceled, true)),
            (_, true) => Err((Ran::TimedOut, true)),
            (Some(_), _) => Err((Ran::Canceled, true)),
            (None, false) => loop {
                match input.next() {
                    Some(Ok(Ev::Fetched(d))) => break Ok(d),
                    Some(Ok(Ev::Cancel)) => break Err((Ran::Canceled, true)),
                    Some(Ok(_)) => {}
                    // the runner is gone
                    Some(Err(_)) => break Err((Ran::Canceled, false)),
                    None => break Err((Ran::TimedOut, true)),
                }
            },
        };
        let answer = match answer {
            Ok(a) => a,
            Err((ran, pending)) => {
                if pending {
                    self.stray_fetches += 1;
                }
                if matches!(ran, Ran::Canceled) {
                    self.canceled = true;
                }
                return Err(ran);
            }
        };
        let pinned = answer.ok_or_else(|| Ran::Invalid(format!("`{reference}` couldn't be fetched")))?;
        unpacked.map_err(|e| Ran::Invalid(format!("can't unpack `{reference}`: {e}")))?;
        Ok(pinned)
    }

    /// A string of a function with its expressions evaluated, as text.
    fn text(&self, s: &str, fr: &Frame<'_>, env: &[(String, String)]) -> Result<String, String> {
        crate::step::render(forgust_expr::function_template(s), &FuncScope { run: RunScope { agent: self, env }, fr })
    }

    /// A value of a function (an input it gives, an output) with its
    /// expressions evaluated: a string that is one expression keeps the
    /// value's type.
    fn value(&self, v: &Value, fr: &Frame<'_>, env: &[(String, String)]) -> Result<Value, String> {
        Ok(match v {
            Value::String(s) => {
                let parts = forgust_expr::function_template(s)?;
                match parts.as_slice() {
                    [Part::Expr { src, expr }] => {
                        let scope = FuncScope { run: RunScope { agent: self, env }, fr };
                        if let Expr::Ctx(path) = expr
                            && let Some(j) = scope.json(path)
                        {
                            j
                        } else {
                            json_of(forgust_expr::eval(expr, &scope).map_err(|e| format!("in `${{{{ {src} }}}}`: {e}"))?)
                        }
                    }
                    _ => Value::String(self.text(s, fr, env)?),
                }
            }
            Value::Array(items) => Value::Array(items.iter().map(|i| self.value(i, fr, env)).collect::<Result<_, _>>()?),
            Value::Object(m) => {
                Value::Object(m.iter().map(|(k, i)| self.value(i, fr, env).map(|i| (k.clone(), i))).collect::<Result<_, _>>()?)
            }
            other => other.clone(),
        })
    }
}

/// What a function's expressions read: its own context first, then what a
/// workflow step reads.
struct FuncScope<'a> {
    run: RunScope<'a>,
    fr: &'a Frame<'a>,
}

impl FuncScope<'_> {
    /// A function's own values, as JSON; None for the step's context.
    fn json(&self, path: &[String]) -> Option<Value> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let fr = self.fr;
        let path_text = |p: &Path| Value::String(p.display().to_string());
        Some(match p.as_slice() {
            ["inputs", name, rest @ ..] => at(fr.inputs.iter().find(|(k, _)| k == name).map(|(_, v)| v), rest),
            ["steps", step, "outputs", name, rest @ ..] => {
                at(fr.steps.get(*step).and_then(|o| o.iter().rev().find(|(k, _)| k == name)).map(|(_, v)| v), rest)
            }
            ["func_dir"] => path_text(fr.dir),
            ["work_dir"] => path_text(fr.work_dir),
            ["output_file"] => path_text(fr.output_file),
            ["export_file"] => path_text(fr.export_file),
            ["vars", name] => self.run.agent.job_var(name).map_or(Value::Null, Value::String),
            _ => return None,
        })
    }
}

impl Scope for FuncScope<'_> {
    fn get(&self, path: &[String]) -> Result<Val, EvalError> {
        match (self.json(path), path.first().map(String::as_str)) {
            (Some(v), _) => Ok(val_of(v)),
            (None, Some("inputs" | "steps" | "vars")) => {
                Err(EvalError::Invalid(format!("`{}`: in a function, write `{}.NAME`", path.join("."), path[0])))
            }
            (None, _) => self.run.get(path),
        }
    }

    fn status(&self, f: &str) -> Result<Val, EvalError> {
        self.run.status(f)
    }
}

/// The key of a git action in [`Agent::pinned`], apart from OCI references.
pub(crate) fn git_key(reference: &str) -> String {
    format!("git {reference}")
}

/// The marker of a function folder that was unpacked whole.
const DONE: &str = ".forgust-fetched";

/// `sha256:ab…` as a folder name.
/// Where functions are kept: the agent's own folder, made here or checked
/// (a folder someone else made, or a link, is refused: the steps' user
/// could put a function there, or point it elsewhere).
fn functions_base() -> std::io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let base = std::env::temp_dir().join("forgust-functions");
    match private_dir(&base) {
        Ok(()) => return Ok(base),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let m = std::fs::symlink_metadata(&base)?;
    // SAFETY: geteuid has no preconditions
    let me = unsafe { libc::geteuid() };
    if !m.file_type().is_dir() || m.uid() != me || m.mode() & 0o022 != 0 {
        return Err(std::io::Error::other(format!("{} isn't the agent's own folder", base.display())));
    }
    Ok(base)
}

/// A new folder the agent owns, `rwxr-xr-x` whatever the umask; an error
/// if something is there already.
fn private_dir(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().mode(0o755).create(p)?;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755))
}

fn dir_name(digest: &str) -> String {
    digest.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// What `rest` names inside `v` (keys of objects, indexes of arrays); Null
/// for what isn't there.
pub(crate) fn at(v: Option<&Value>, rest: &[&str]) -> Value {
    let mut v = v.unwrap_or(&Value::Null);
    for k in rest {
        v = match v {
            Value::Object(m) => m.get(*k).unwrap_or(&Value::Null),
            Value::Array(a) => match k.parse::<usize>() {
                Ok(i) => a.get(i).unwrap_or(&Value::Null),
                Err(_) => return Value::Null,
            },
            _ => return Value::Null,
        };
    }
    v.clone()
}

pub(crate) fn val_of(v: Value) -> Val {
    match v {
        Value::Null => Val::Null,
        Value::Bool(b) => Val::Bool(b),
        Value::Number(n) => Val::Num(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => Val::Str(s),
        other => Val::Str(other.to_string()),
    }
}

fn json_of(v: Val) -> Value {
    match v {
        Val::Null => Value::Null,
        Val::Bool(b) => Value::Bool(b),
        Val::Num(n) if n.fract() == 0.0 && n.abs() < 9e15 => Value::from(n as i64),
        Val::Num(n) => serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number),
        Val::Str(s) => Value::String(s),
    }
}

/// An output as `steps.<id>.outputs` reads it: text, JSON for a list or a struct.
pub(crate) fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Whether `program` is in the `PATH` of `env`.
fn in_path(env: &[(String, String)], program: &str) -> bool {
    let path = env.iter().rev().find(|(k, _)| k == "PATH").map_or("/usr/local/bin:/usr/bin:/bin", |(_, v)| v.as_str());
    path.split(':').any(|d| !d.is_empty() && Path::new(d).join(program).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_and_texts() {
        assert_eq!(val_of(json!({"a": 1})), Val::Str(r#"{"a":1}"#.into()));
        assert_eq!(json_of(Val::Num(3.0)), json!(3));
        assert_eq!(json_of(Val::Num(1.5)), json!(1.5));
        assert_eq!(text_of(&json!([1, 2])), "[1,2]");
        assert_eq!(text_of(&json!("x")), "x");
        assert_eq!(dir_name("sha256:ab12"), "sha256-ab12");
        let v = json!({"a": [{"b": 1}]});
        assert_eq!(at(Some(&v), &["a", "0", "b"]), json!(1));
        assert_eq!(at(Some(&v), &["a", "x"]), Value::Null);
        assert_eq!(at(None, &["a"]), Value::Null);
    }
}
