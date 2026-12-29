//! `forgust-runner-agent`: runs a job's steps where the job runs, the same
//! agent for every executor. The executor starts it as the entrypoint of the job's
//! container (VM, pod…); it reads the job on stdin and writes frames on
//! stdout ([`forgust_runner_protocol::agent`]).
//!
//! Each step runs in its own process group, with stdin closed and stdout and
//! stderr in one pipe; a cancel or a step timeout sends SIGTERM to the group,
//! then SIGKILL 10 s later. Output is masked here, before it leaves the job.
//!
//! Runtime `${{ }}` expressions (`steps`, `env`, `secrets`, `job`,
//! `runner`, the status functions) are evaluated here too, from what the
//! earlier steps left: their outcomes, their step files ([`files`]) and
//! the masks they added ([`commands`]).

mod action;
mod commands;
mod composite;
mod container;
mod files;
mod js;
mod mask;
mod phases;
mod step;
mod transfer;
mod user;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use forgust_expr::{EvalError, RuntimeRef, Scope, Val};
use forgust_runner_protocol::agent::{self, AgentJob, ContainerImage, ContainerRun, FRAME_MAX, FromAgent, KIND_DATA, KIND_LOG, ToAgent};
use forgust_runner_protocol::job::{Cache, Checkout, Paths, Piece, PinKind, Shell, Step, StepKind, Text, Transfer, When};
use forgust_runner_protocol::message::{FailureReason, Outcome};
use forgust_runner_protocol::transfer::unscoped_cache_key;

use crate::commands::StepLog;
use crate::mask::{Masker, Secrets};
use crate::step::{Gate, StepState};

/// SIGTERM, then this long before SIGKILL.
const KILL_GRACE: Duration = Duration::from_secs(10);
/// After a step's process exits, how long its output may still take to end
/// (a background process it started can keep the pipe open for ever).
const DRAIN: Duration = Duration::from_secs(2);
/// How long a transfer waits for the rest of a function given up on.
const SETTLE: Duration = Duration::from_secs(60);

fn main() {
    let out = Out(Arc::new(Mutex::new(std::io::stdout())));
    let (tx, rx) = mpsc::channel();
    let tx = Arc::new(tx);
    let events = Arc::downgrade(&tx);
    std::thread::spawn(move || read_input(&tx));
    let job = match rx.recv() {
        Ok(Ev::Start(job)) => job,
        _ => {
            out.event(&FromAgent::canceled());
            return;
        }
    };
    let mut agent = Agent::new(*job, out.clone(), events, rx);
    let done = agent.run();
    out.event(&done);
    agent.save_late();
    out.event(&FromAgent::Saved);
}

enum Ev {
    Start(Box<AgentJob>),
    Cancel,
    Data(Vec<u8>),
    DataEnd,
    /// The runner's verdict, and the key of the cache it restored.
    TransferDone(bool, Option<String>),
    /// The runner's answer to a function's fetch: the digest it pulled.
    Fetched(Option<String>),
    /// What a Docker action's container (by id) printed.
    Output(u32, Vec<u8>),
    /// The container (by id) ended: its exit code, None if it didn't run.
    ContainerEnded(u32, Option<i32>),
    /// The process [`Agent::spawn`] waits for ended: sent once for each, and
    /// read there.
    Exited(std::io::Result<ExitStatus>),
}

/// The runner's messages; the end of input cancels.
fn read_input(tx: &mpsc::Sender<Ev>) {
    let mut input = BufReader::new(std::io::stdin());
    let mut line = String::new();
    // the bytes after a `Data` or `Output` line
    let bytes = |input: &mut BufReader<std::io::Stdin>, len: usize| {
        let mut data = vec![0; len];
        input.read_exact(&mut data).map(|()| data)
    };
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        let ev = match serde_json::from_str::<ToAgent>(&line) {
            Ok(ToAgent::Start(job)) => Ev::Start(job),
            Ok(ToAgent::Cancel) => Ev::Cancel,
            Ok(ToAgent::Data { len }) => match bytes(&mut input, len) {
                Ok(data) => Ev::Data(data),
                Err(_) => break,
            },
            Ok(ToAgent::DataEnd) => Ev::DataEnd,
            Ok(ToAgent::TransferDone { ok, matched_key }) => Ev::TransferDone(ok, matched_key),
            Ok(ToAgent::Fetched { digest }) => Ev::Fetched(digest),
            Ok(ToAgent::Output { id, len }) => match bytes(&mut input, len) {
                Ok(data) => Ev::Output(id, data),
                Err(_) => break,
            },
            Ok(ToAgent::ContainerEnded { id, exit_code }) => Ev::ContainerEnded(id, exit_code),
            Err(e) => {
                eprintln!("forgust agent: ignoring input: {e}");
                continue;
            }
        };
        if tx.send(ev).is_err() {
            return;
        }
    }
    let _ = tx.send(Ev::Cancel);
}

/// A transfer's tar, as data frames on stdout.
struct DataOut {
    out: Out,
    buf: Vec<u8>,
}

impl Write for DataOut {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        if self.buf.len() >= FRAME_MAX / 2 {
            self.flush()?;
        }
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        for piece in self.buf.chunks(FRAME_MAX / 2) {
            self.out.frame(&agent::encode(KIND_DATA, piece));
        }
        self.buf.clear();
        Ok(())
    }
}

/// An outgoing tar as `transfer.tar` of the job's out directory
/// ([`agent::OUT_DIR`] unless the executor names another), for the runner
/// to read out of the environment: root's in a container, so the steps'
/// user can't read or swap it. Removed when dropped, once the runner
/// answered.
struct OutFile(PathBuf);

impl OutFile {
    /// Pack into the file of `dir`: None when it can't be written (not
    /// root, a full or read-only disk), the file then removed and the tar
    /// to go on stdout.
    fn pack(ws: &Path, sel: &transfer::Selection, dir: &Path) -> Option<(Self, transfer::Packed)> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(dir)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return None;
        }
        let path = dir.join(agent::OUT_FILE_NAME);
        let _ = std::fs::remove_file(&path);
        let f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).ok()?;
        // removed on any failure below, by the drop
        let file = Self(path);
        let packed = transfer::pack(ws, sel, std::io::BufWriter::with_capacity(1 << 20, f)).ok()?;
        Some((file, packed))
    }
}

impl Drop for OutFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A transfer's tar, from the runner's `Data` lines until `DataEnd`.
struct DataIn<'a> {
    rx: &'a mpsc::Receiver<Ev>,
    chunk: Vec<u8>,
    at: usize,
    ended: bool,
    /// Set when a cancel, a `TransferDone` or a `Fetched` came instead of data.
    interrupted: Option<Ev>,
    /// None: waits as long as it takes.
    deadline: Option<Instant>,
    /// The deadline passed first.
    timed_out: bool,
}

impl<'a> DataIn<'a> {
    fn new(rx: &'a mpsc::Receiver<Ev>, deadline: Option<Instant>) -> Self {
        Self { rx, chunk: Vec::new(), at: 0, ended: false, interrupted: None, deadline, timed_out: false }
    }

    /// The next event, by the deadline: None once it passed.
    fn next(&mut self) -> Option<Result<Ev, mpsc::RecvError>> {
        match next_by(self.rx, self.deadline) {
            Ok(ev) => Some(Ok(ev)),
            Err(RecvTimeoutError::Timeout) => {
                self.timed_out = true;
                None
            }
            Err(RecvTimeoutError::Disconnected) => Some(Err(mpsc::RecvError)),
        }
    }
}

impl Read for DataIn<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.chunk.len() {
            if self.ended {
                return Ok(0);
            }
            let Some(next) = self.next() else {
                self.ended = true;
                return Err(std::io::Error::other("the transfer took longer than the step may"));
            };
            match next {
                Ok(Ev::Data(d)) => {
                    self.chunk = d;
                    self.at = 0;
                }
                Ok(Ev::DataEnd) => self.ended = true,
                Ok(other @ (Ev::Cancel | Ev::TransferDone(..) | Ev::Fetched(_))) => {
                    self.ended = true;
                    self.interrupted = Some(other);
                    return Err(std::io::Error::other("the transfer was interrupted"));
                }
                // a container given up on still ending
                Ok(Ev::Start(_) | Ev::Output(..) | Ev::ContainerEnded(..) | Ev::Exited(_)) => {}
                Err(_) => {
                    self.ended = true;
                    self.interrupted = Some(Ev::Cancel);
                    return Err(std::io::Error::other("the runner is gone"));
                }
            }
        }
        let n = out.len().min(self.chunk.len() - self.at);
        out[..n].copy_from_slice(&self.chunk[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// The agent's stdout, shared by the threads that write to it.
#[derive(Clone)]
struct Out(Arc<Mutex<std::io::Stdout>>);

impl Out {
    fn frame(&self, bytes: &[u8]) {
        let mut o = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // a closed stdout: the runner is gone, and the end of input stops us
        let _ = o.write_all(bytes).and_then(|()| o.flush());
    }

    fn log(&self, data: &[u8]) {
        for piece in data.chunks(64 * 1024) {
            self.frame(&agent::encode(KIND_LOG, piece));
        }
    }

    fn event(&self, ev: &FromAgent) {
        self.frame(&agent::encode_event(ev));
    }
}

enum Ran {
    Exit(i32),
    Signal(i32),
    /// The program isn't in the image.
    NotFound,
    SpawnFailed(std::io::Error),
    TimedOut,
    /// A transfer step: whether it went well (what didn't is logged).
    Transfer(bool),
    Canceled,
    /// The step couldn't be set up (an expression that can't be evaluated…).
    Invalid(String),
}

struct Agent {
    job: AgentJob,
    out: Out,
    /// Sends to `rx`; the reader of the runner's messages holds it, so `rx`
    /// disconnects once they end.
    events: Weak<mpsc::Sender<Ev>>,
    rx: mpsc::Receiver<Ev>,
    secrets: Secrets,
    /// Environment of every step (the image's, then the job's, then what
    /// steps added through their env file).
    env: Vec<(String, String)>,
    /// Directories steps added through their path file, latest first.
    path: Vec<String>,
    /// The steps that ran or were skipped, by id.
    steps: HashMap<String, StepState>,
    failed: Option<Option<i32>>,
    canceled: bool,
    /// Who the steps run as, when not the agent's own user.
    user: Option<user::User>,
    /// File variables to write before the first step: (path, content).
    files: Vec<(PathBuf, String)>,
    /// Functions' output files made so far.
    files_seq: usize,
    /// Functions by reference, as the pipeline or the runner pinned them in this job.
    pinned: HashMap<String, String>,
    /// What actions' `pre` kept for their `main`, by step number.
    pre_states: HashMap<usize, Vec<(String, String)>>,
    /// The `post` of each action whose `main` ran, in that order.
    posts: Vec<phases::Post>,
    /// A `post` failed: the job fails once its last steps ran.
    posts_failed: Option<Option<i32>>,
    /// Fetches given up on (a cancel, a timeout) whose files and answer the
    /// runner may still send: read and dropped before the next transfer.
    stray_fetches: usize,
    /// `github.event`: the event's JSON, read once.
    event: std::cell::OnceCell<serde_json::Value>,
    /// The folders Docker actions see in `/github` are made.
    github_ready: bool,
    /// Docker actions' containers asked for so far: the last one's id.
    containers: u32,
    /// The caches found under their own key, with their files as they came:
    /// one that is still so has nothing to save.
    restored: Vec<(Cache, transfer::Tree)>,
    /// The caches a step may save though they came under their own key
    /// (`actions/cache` doesn't then).
    saves: Vec<Cache>,
    /// Only the job's own ends are left to run: its caches to save, its
    /// artifacts to upload.
    ending: bool,
    /// The caches to save once the job's result is out, by step: nothing
    /// waits for them, nor fails with them.
    late: Vec<(String, StepKind)>,
}

impl Agent {
    fn new(job: AgentJob, out: Out, events: Weak<mpsc::Sender<Ev>>, rx: mpsc::Receiver<Ev>) -> Self {
        let secrets =
            Secrets::new(job.env.iter().filter(|e| e.masked).map(|e| e.value.clone()).chain([job.token.clone(), basic_auth(&job.token)]));
        // a file variable's value becomes its file's path (masking still knows the content)
        let mut files = Vec::new();
        let mut env: Vec<(String, String)> = Vec::with_capacity(job.env.len() + 1);
        for e in &job.env {
            if e.file {
                let path = variable_file(&e.name);
                env.push((e.name.clone(), path.display().to_string()));
                files.push((path, e.value.clone()));
            } else {
                env.push((e.name.clone(), e.value.clone()));
            }
        }
        env.push(("FORGUST_WORKSPACE".into(), job.workspace.clone()));
        // what GitHub's runner sets, unless the job set them
        for (k, v) in runner_vars(&job.workspace) {
            if !env.iter().any(|(n, _)| *n == k) {
                env.push((k, v));
            }
        }
        // a function or an action the job's steps name, called again by another, runs as pinned
        let pinned = job
            .steps
            .iter()
            .filter_map(|s| {
                s.kind.pin().and_then(|(r, d, kind)| match kind {
                    PinKind::Function => Some((r.to_owned(), d)),
                    PinKind::Action => Some((action::git_key(r), d)),
                    // not called by another one
                    PinKind::Image => None,
                })
            })
            .filter(|(_, d)| !d.is_empty())
            .map(|(r, d)| (r, d.to_owned()))
            .collect();
        Self {
            job,
            out,
            events,
            rx,
            secrets,
            env,
            path: vec![],
            steps: HashMap::new(),
            failed: None,
            canceled: false,
            user: None,
            files,
            files_seq: 0,
            pinned,
            pre_states: HashMap::new(),
            posts: vec![],
            posts_failed: None,
            stray_fetches: 0,
            event: std::cell::OnceCell::new(),
            github_ready: false,
            containers: 0,
            saves: vec![],
            restored: vec![],
            ending: false,
            late: vec![],
        }
    }

    /// Write the file variables, readable only by the steps' user.
    fn write_files(&self) -> std::io::Result<()> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let Some(dir) = self.files.first().and_then(|(p, _)| p.parent()) else { return Ok(()) };
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let owner = self.owner();
        if let Some((uid, gid)) = owner {
            std::os::unix::fs::chown(dir, Some(uid), Some(gid))?;
        }
        // in order: of two with one name, the later one's content stays
        for (path, content) in &self.files {
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
            f.write_all(content.as_bytes())?;
            if let Some((uid, gid)) = owner {
                std::os::unix::fs::chown(path, Some(uid), Some(gid))?;
            }
        }
        Ok(())
    }

    /// The steps' user and group, when the agent switches to them.
    fn owner(&self) -> Option<(u32, u32)> {
        self.user.as_ref().map(|u| (u.uid, u.gid))
    }

    /// `success`, `failure` or `cancelled`: what `job.status` and the
    /// status functions read.
    fn status(&self) -> &'static str {
        match (self.canceled, self.failed) {
            (true, _) => "cancelled",
            (false, Some(_)) => "failure",
            (false, None) => "success",
        }
    }

    fn line(&self, text: &str) {
        self.log(&format!("{text}\n"));
    }

    /// Log text the agent writes itself, masked: a step's name may hold a
    /// value an earlier step masked.
    fn log(&self, text: &str) {
        self.out.log(&self.masked(text));
    }

    /// `text` with the job's secrets masked.
    fn masked(&self, text: &str) -> Vec<u8> {
        let mut m = Masker::new(self.secrets.clone());
        let mut bytes = m.push(text.as_bytes());
        bytes.extend(m.finish());
        bytes
    }

    fn run(&mut self) -> FromAgent {
        if let Err(e) = std::fs::create_dir_all(&self.job.workspace) {
            self.line(&format!("\x1b[31;1mCan't create the workspace {}: {e}\x1b[0m", self.job.workspace));
            return FromAgent::failed(FailureReason::RunnerSystemFailure, None);
        }
        if let Some(spec) = self.job.user.clone()
            && let Err(e) = self.switch_user(&spec)
        {
            self.line(&format!("\x1b[31;1mCan't run the steps as `{spec}`: {e}\x1b[0m"));
            return FromAgent::failed(FailureReason::RunnerConfigurationError, None);
        }
        if let Err(e) = self.write_files() {
            self.line(&format!("\x1b[31;1mCan't write the file variables: {e}\x1b[0m"));
            return FromAgent::failed(FailureReason::RunnerSystemFailure, None);
        }
        // where setup actions keep their tools, the steps' user's
        let tools = tool_cache();
        if std::fs::create_dir_all(&tools).is_ok()
            && let Some((uid, gid)) = self.owner()
        {
            let _ = std::os::unix::fs::chown(&tools, Some(uid), Some(gid));
        }
        // the job's variables with runtime expressions, once, over the others
        // (as those, a step's env file can change them)
        for v in std::mem::take(&mut self.job.runtime_env) {
            match self.render(&v.value, &self.env) {
                Ok(value) => {
                    self.env.retain(|(n, _)| *n != v.name);
                    self.env.push((v.name, value));
                }
                Err(e) => {
                    self.line(&format!("\x1b[31;1mThe job's variable `{}`: {e}\x1b[0m", v.name));
                    return FromAgent::failed(FailureReason::ScriptFailure, None);
                }
            }
        }
        let steps = std::mem::take(&mut self.job.steps);
        self.saves = steps
            .iter()
            .filter(|s| !s.condition.as_deref().is_some_and(|c| c.contains(".outputs.cache-hit != 'true'")))
            .filter_map(|s| if let StepKind::SaveCache(c) = &s.kind { Some(c.clone()) } else { None })
            .collect();
        self.run_pres(&steps);
        // actions' `post` run before the caches are saved and the artifacts uploaded
        let posts_at =
            steps.iter().rposition(|s| !matches!(s.kind, StepKind::SaveCache(_) | StepKind::UploadArtifacts(_))).map_or(0, |i| i + 1);
        for (n, step) in steps.iter().enumerate() {
            if n == posts_at {
                self.run_posts(&steps);
                self.ending = true;
            }
            // a cancel that came between steps
            while let Ok(ev) = self.rx.try_recv() {
                match ev {
                    Ev::Cancel => self.canceled = true,
                    Ev::Fetched(_) => self.stray_fetches = self.stray_fetches.saturating_sub(1),
                    _ => {}
                }
            }
            match self.decide(step) {
                Ok(Some(env)) => self.step(n, step, Ok(env)),
                Ok(None) => {
                    self.steps.insert(step.id.clone(), StepState::skipped());
                }
                Err(e) => self.step(n, step, Err(e)),
            }
        }
        self.run_posts(&steps);
        self.failed = self.failed.or(self.posts_failed);
        let mut done = match (self.canceled, self.failed) {
            (true, _) => FromAgent::canceled(),
            (false, Some(code)) => FromAgent::failed(FailureReason::ScriptFailure, code),
            (false, None) => FromAgent::success(),
        };
        if let FromAgent::Done { outputs, saves, .. } = &mut done {
            if !self.canceled {
                *outputs = self.job_outputs();
            }
            *saves = self.late.iter().map(|(id, _)| id.clone()).collect();
        }
        done
    }

    /// Save the caches left for after the job's result: each as a step
    /// again for the runner, whose log is closed.
    fn save_late(&mut self) {
        for (id, kind) in std::mem::take(&mut self.late) {
            self.out.event(&FromAgent::StepStarted { id: id.clone() });
            let (ran, _) = self.move_files(&id, &kind);
            let (outcome, exit_code) = self.ended(&format!("Step `{id}`"), ran);
            self.out.event(&FromAgent::StepEnded { id, outcome, exit_code });
            if outcome == Outcome::Canceled {
                return;
            }
        }
    }

    /// The job's `outputs:`, evaluated once its steps ended. One that can't be
    /// evaluated is said in the log and left out; one holding a masked value
    /// too, as on GitHub: it would leave the job unmasked.
    fn job_outputs(&self) -> std::collections::BTreeMap<String, String> {
        let mut out = std::collections::BTreeMap::new();
        for o in &self.job.outputs {
            match self.render(&o.value, &self.env) {
                Ok(v) => {
                    if self.masked(&v) == v.as_bytes() {
                        out.insert(o.name.clone(), v);
                    } else {
                        self.line(&format!("\x1b[33;1mThe output `{}` holds a masked value: left out\x1b[0m", o.name));
                    }
                }
                Err(e) => self.line(&format!("\x1b[33;1mThe output `{}`: {e}\x1b[0m", o.name)),
            }
        }
        out
    }

    /// Steps run as `spec` from now on; it gets the workspace.
    fn switch_user(&mut self, spec: &str) -> Result<(), String> {
        // SAFETY: geteuid has no preconditions
        if unsafe { libc::geteuid() } != 0 {
            // not root: the engine already made us that user, or we can't change
            return Ok(());
        }
        let u = user::resolve(spec, Path::new("/"))?;
        std::os::unix::fs::chown(&self.job.workspace, Some(u.uid), Some(u.gid)).map_err(|e| format!("giving it the workspace: {e}"))?;
        // the image's user would have had these (later job variables still win)
        let mut env = vec![("HOME".to_string(), u.home.clone())];
        if let Some(n) = &u.name {
            env.push(("USER".into(), n.clone()));
            env.push(("LOGNAME".into(), n.clone()));
        }
        env.append(&mut self.env);
        self.env = env;
        self.user = Some(u);
        Ok(())
    }

    /// Whether a step runs (its `when`, and its `if:`: without a status
    /// function in it, both must allow it), and if so its environment, which
    /// its `if:` reads.
    fn decide(&self, step: &Step) -> Result<Option<Vec<(String, String)>>, String> {
        let allowed = match step.when {
            When::Success => self.status() == "success",
            When::Failure => self.status() == "failure",
            When::Always => true,
        };
        let gate = Gate::of(step.condition.as_deref(), allowed)?;
        if matches!(gate, Gate::Skip) {
            return Ok(None);
        }
        let env = self.step_env(step)?;
        Ok(gate.runs(&RunScope { agent: self, env: &env })?.then_some(env))
    }

    /// A text with its expressions evaluated against `env`.
    fn render(&self, t: &Text, env: &[(String, String)]) -> Result<String, String> {
        let pieces = match t {
            Text::Plain(s) => return Ok(s.clone()),
            Text::Parts(p) => p,
        };
        let scope = RunScope { agent: self, env };
        let mut out = String::new();
        for p in pieces {
            match p {
                Piece::Text(s) => out.push_str(s),
                Piece::Expr(src) => {
                    let v = forgust_expr::parse(src).map_err(EvalError::Invalid).and_then(|e| forgust_expr::eval(&e, &scope));
                    match v {
                        Ok(v) => out.push_str(&v.to_string()),
                        Err(e) => return Err(format!("in `{p}`: {e}")),
                    }
                }
            }
        }
        Ok(out)
    }

    /// The step's environment: the job's, `PATH` with the steps' directories
    /// first, then the step's variables, each evaluated against those before
    /// it.
    fn step_env(&self, step: &Step) -> Result<Vec<(String, String)>, String> {
        let mut env = self.env.clone();
        if !self.path.is_empty() {
            let path = format!("{}:{}", self.path.join(":"), path_of(&env));
            env.push(("PATH".into(), path));
        }
        for v in &step.env {
            let value = self.render(&v.value, &env).map_err(|e| format!("`env.{}`: {e}", v.name))?;
            env.push((v.name.clone(), value));
        }
        Ok(env)
    }

    /// Run a step, with its environment or why it has none.
    fn step(&mut self, n: usize, step: &Step, env: Result<Vec<(String, String)>, String>) {
        let section: String =
            step.id.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') { c } else { '_' }).collect();
        let section = format!("step_{n}_{section}");
        self.out.event(&FromAgent::StepStarted { id: step.id.clone() });
        self.log(&section_start(&section, &format!("\x1b[36;1m{}\x1b[0m", step.name), false));
        let dir = match &step.working_directory {
            Some(d) => Path::new(&self.job.workspace).join(d),
            None => PathBuf::from(&self.job.workspace),
        };
        let timeout = step.timeout_secs.map(Duration::from_secs);
        let (ran, outputs) = match env {
            Err(e) => (Ran::Invalid(e), vec![]),
            Ok(env) => match &step.kind {
                StepKind::Run { script, shell } => match self.render(script, &env) {
                    Err(e) => (Ran::Invalid(format!("its script: {e}")), vec![]),
                    Ok(script) => {
                        let (ran, written) = self.run_script(n, n, &section, &script, shell, &dir, &env, timeout);
                        (ran, self.apply(written).outputs)
                    }
                },
                StepKind::Checkout(c) => (self.checkout(&section, c, &env, timeout), vec![]),
                StepKind::Action(a) => self.action(n, &section, &step.id, a, env, timeout),
                kind @ (StepKind::RestoreCache(_)
                | StepKind::SaveCache(_)
                | StepKind::DownloadArtifacts { .. }
                | StepKind::UploadArtifacts(_)) => self.transfer(&step.id, kind),
            },
        };
        let (outcome, exit_code) = self.ended(&format!("Step `{}`", step.name), ran);
        let outcome = if self.canceled && outcome == Outcome::Failed { Outcome::Canceled } else { outcome };
        if outcome == Outcome::Failed && !step.continue_on_error && self.failed.is_none() {
            self.failed = Some(exit_code);
        }
        self.steps.insert(step.id.clone(), StepState::ran(outcome, step.continue_on_error, outputs));
        self.out.log(section_end(&section).as_bytes());
        self.out.event(&FromAgent::StepEnded { id: step.id.clone(), outcome, exit_code });
    }

    /// How a step (`what`: "Step `x`") or a phase of one ended, said when
    /// it went wrong: its outcome and exit code.
    fn ended(&mut self, what: &str, ran: Ran) -> (Outcome, Option<i32>) {
        match ran {
            Ran::Exit(0) => (Outcome::Success, Some(0)),
            Ran::Exit(code) => {
                self.line(&format!("\x1b[31;1m{what} exited with code {code}\x1b[0m"));
                (Outcome::Failed, Some(code))
            }
            Ran::Signal(sig) => {
                if !self.canceled {
                    self.line(&format!("\x1b[31;1m{what} was killed by signal {sig}\x1b[0m"));
                }
                (Outcome::Failed, None)
            }
            Ran::TimedOut => {
                self.line(&format!("\x1b[31;1m{what} timed out\x1b[0m"));
                (Outcome::Failed, None)
            }
            Ran::NotFound => (Outcome::Failed, Some(127)),
            Ran::Transfer(true) => (Outcome::Success, None),
            Ran::Transfer(false) => (Outcome::Failed, None),
            Ran::Canceled => {
                self.canceled = true;
                (Outcome::Canceled, None)
            }
            Ran::SpawnFailed(e) => {
                self.line(&format!("\x1b[31;1m{what} couldn't start: {e}\x1b[0m"));
                (Outcome::Failed, None)
            }
            Ran::Invalid(e) => {
                self.line(&format!("\x1b[31;1m{what}: {e}\x1b[0m"));
                (Outcome::Failed, None)
            }
        }
    }

    /// A variable for every later step.
    fn set_env(&mut self, k: String, v: String) {
        self.env.retain(|(n, _)| *n != k);
        self.env.push((k, v));
    }

    /// A variable as the job gave it (a file variable: its file's path).
    fn job_var(&self, name: &str) -> Option<String> {
        let e = self.job.env.iter().rev().find(|e| e.name == name)?;
        Some(if e.file { variable_file(&e.name).display().to_string() } else { e.value.clone() })
    }

    /// A `run:` step's script, in its shell.
    #[expect(clippy::too_many_arguments)]
    fn script(
        &mut self,
        n: usize,
        section: &str,
        script: &str,
        shell: &Shell,
        dir: &Path,
        env: &[(String, String)],
        timeout: Option<Duration>,
    ) -> Ran {
        let path = std::env::temp_dir().join(format!("forgust-step-{n}"));
        if let Err(e) = std::fs::write(&path, script) {
            return Ran::SpawnFailed(e);
        }
        let path = path.to_string_lossy().into_owned();
        let argv: Vec<String> = match shell {
            Shell::Sh => vec!["sh".into(), "-e".into(), path],
            Shell::Bash => vec!["bash".into(), "--noprofile".into(), "--norc".into(), "-eo".into(), "pipefail".into(), path],
            Shell::Python => vec!["python3".into(), path],
            Shell::Pwsh => vec!["pwsh".into(), "-NoLogo".into(), "-NoProfile".into(), "-NonInteractive".into(), "-File".into(), path],
            Shell::Custom(line) => line.split_whitespace().map(|w| w.replace("{0}", &path)).collect(),
        };
        let Some((program, args)) = argv.split_first() else {
            return Ran::SpawnFailed(std::io::Error::other("empty shell command"));
        };
        let mut cmd = Command::new(program);
        cmd.args(args).current_dir(dir).envs(env.iter().map(|(k, v)| (k, v)));
        let ran = self.spawn(cmd, timeout, section, true);
        if matches!(ran, Ran::NotFound) {
            self.line(&format!("\x1b[31;1m`{program}` isn't in this image: install it, or pick another `shell:`\x1b[0m"));
        }
        ran
    }

    /// Read and drop what the runner still sends of fetches given up on,
    /// for a while: whether it's all in (or the runner is gone).
    fn settle(&mut self) -> bool {
        let until = Instant::now() + SETTLE;
        while self.stray_fetches > 0 {
            match next_by(&self.rx, Some(until)) {
                Ok(Ev::Fetched(_)) => self.stray_fetches -= 1,
                Ok(Ev::Cancel) => self.canceled = true,
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return false,
                Err(RecvTimeoutError::Disconnected) => self.stray_fetches = 0,
            }
        }
        true
    }

    /// A transfer step's file side, and its outputs: a cache restore's
    /// `cache-hit` (`true` when its own key's cache was there and unpacked)
    /// and `cache-matched-key` (the key of the one unpacked, a fallback's
    /// included), as `actions/cache` has them. A changed cache saved as the
    /// job ends is left for after its result.
    fn transfer(&mut self, id: &str, kind: &StepKind) -> (Ran, Vec<(String, String)>) {
        if let StepKind::SaveCache(c) = kind {
            if self.unchanged(c) {
                self.line(&format!("Cache {} hasn't changed since it was restored: nothing to save", c.key));
                self.out.event(&FromAgent::Unchanged { id: id.to_owned() });
                let ran = self.verdict().map_or(Ran::Canceled, |_| Ran::Transfer(true));
                return (ran, vec![]);
            }
            if self.ending {
                self.line(&format!("Saving cache {} after the job's result", c.key));
                self.late.push((id.to_owned(), kind.clone()));
                return (Ran::Transfer(true), vec![]);
            }
        }
        let (ran, came) = self.move_files(id, kind);
        let outputs = match kind {
            StepKind::RestoreCache(c) => {
                // the runner names it without its scope
                let own = unscoped_cache_key(&c.key);
                let mut out = vec![("cache-hit".to_owned(), (came.as_deref() == Some(own)).to_string())];
                out.extend(came.map(|m| ("cache-matched-key".to_owned(), m)));
                out
            }
            _ => vec![],
        };
        (ran, outputs)
    }

    /// Wait for the runner's side of a transfer: whether it went well, and
    /// the key it named. None when the job is canceled first.
    fn verdict(&self) -> Option<(bool, Option<String>)> {
        loop {
            match self.rx.recv() {
                Ok(Ev::TransferDone(ok, key)) => return Some((ok, key)),
                Ok(Ev::Cancel) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }

    /// Whether the cache `c` was found under its own key and its files are
    /// still as they came.
    fn unchanged(&self, c: &Cache) -> bool {
        let restored = self.restored.iter().rev().find(|(r, _)| r.key == c.key && r.files == c.files);
        restored.is_some_and(|(_, was)| {
            let sel = transfer::Selection::new(&c.files);
            was.is_still(Path::new(&self.job.workspace), &sel)
        })
    }

    /// Note the cache `c`, just found under its own key and `unpacked`,
    /// unless the workspace had files of its paths that didn't come with it,
    /// or it brought others: saving it would then make another one. Nor when
    /// no step saves it.
    fn note_restored(&mut self, c: &Cache, unpacked: Vec<String>) {
        if !self.saves.iter().any(|s| s.key == c.key && s.files == c.files) {
            return;
        }
        let sel = transfer::Selection::new(&c.files);
        if let Ok(tree) = transfer::Tree::of(Path::new(&self.job.workspace), &sel)
            && tree.is_exactly(unpacked)
        {
            self.restored.push((c.clone(), tree));
        }
    }

    /// The files of a transfer step and, when some came in and were
    /// unpacked, the key the runner named for them (a cache's). A cache is a
    /// speed-up: a cache that can't be packed or unpacked is a warning,
    /// never a failure.
    fn move_files(&mut self, id: &str, kind: &StepKind) -> (Ran, Option<String>) {
        let ws = PathBuf::from(&self.job.workspace);
        let is_cache = matches!(kind, StepKind::RestoreCache(_) | StepKind::SaveCache(_));
        let warn = |agent: &Self, what: String| {
            let color = if is_cache { 33 } else { 31 };
            agent.line(&format!("\x1b[{color};1m{what}\x1b[0m"));
        };
        if !self.settle() {
            warn(self, "A function the job gave up on is still being sent: the transfer can't start".into());
            return (Ran::Transfer(is_cache), None);
        }
        match kind.transfer() {
            Some(Transfer::Out) => {
                // an upload's archive and reports: the runner splits them by the same paths
                let groups: Vec<Paths> = match kind {
                    StepKind::SaveCache(c) => vec![c.files.clone()],
                    StepKind::UploadArtifacts(a) => a
                        .archive
                        .iter()
                        .cloned()
                        .chain(a.reports.iter().map(|r| Paths { paths: r.paths.clone(), exclude: vec![] }))
                        .collect(),
                    _ => vec![],
                };
                let wanted = groups.iter().flat_map(|g| g.paths.iter().map(String::as_str)).collect::<Vec<_>>().join(", ");
                let sel = transfer::Selection::union(&groups);
                // a file the runner reads out of the environment, else data
                // frames on stdout: nothing went to the runner yet either way
                let out_dir = PathBuf::from(self.job.out_dir.as_deref().unwrap_or(agent::OUT_DIR));
                let (file, packed) = match OutFile::pack(&ws, &sel, &out_dir) {
                    Some((f, p)) => (Some(f), Ok(p)),
                    None => (None, transfer::pack(&ws, &sel, &mut DataOut { out: self.out.clone(), buf: Vec::new() })),
                };
                match packed {
                    Ok(p) => {
                        let in_file = file.is_some();
                        self.out.event(&FromAgent::Packed { id: id.to_owned(), files: p.files, bytes: p.bytes, in_file });
                    }
                    Err(e) => {
                        warn(self, format!("Can't pack {wanted}: {e}"));
                        return (Ran::Transfer(is_cache), None);
                    }
                }
                // the runner keeps or uploads it
                let ran = self.verdict().map_or(Ran::Canceled, |(ok, _)| Ran::Transfer(ok || is_cache));
                (ran, None)
            }
            Some(Transfer::In) => {
                let owner = self.user.as_ref().map(|u| (u.uid, u.gid));
                let mut input = DataIn::new(&self.rx, None);
                // wait for the first data, or for a transfer with nothing to unpack
                // data: there is something (a cache: a hit)
                let came = match self.rx.recv() {
                    Ok(Ev::Data(d)) => {
                        input.chunk = d;
                        true
                    }
                    Ok(Ev::DataEnd) => {
                        input.ended = true;
                        false
                    }
                    Ok(Ev::TransferDone(ok, _)) => return (Ran::Transfer(ok || is_cache), None),
                    Ok(_) | Err(_) => return (Ran::Canceled, None),
                };
                let unpacked = transfer::unpack(&ws, &mut input, owner);
                // the rest of the tar (its end padding), then the runner's verdict
                let mut rest = std::io::sink();
                let _ = std::io::copy(&mut input, &mut rest);
                let verdict = match input.interrupted.take() {
                    Some(Ev::TransferDone(ok, key)) => Some((ok, key)),
                    Some(_) => return (Ran::Canceled, None),
                    None => match self.verdict() {
                        None => return (Ran::Canceled, None),
                        came => came,
                    },
                };
                match (unpacked, verdict) {
                    (Ok(entries), Some((ok, key))) => {
                        let key = key.filter(|_| came && ok);
                        if let StepKind::RestoreCache(c) = kind
                            && key.as_deref() == Some(unscoped_cache_key(&c.key))
                        {
                            self.note_restored(c, entries);
                        }
                        (Ran::Transfer(ok || is_cache), key)
                    }
                    (Err(e), Some((true, _))) => {
                        warn(self, format!("Can't unpack: {e}"));
                        (Ran::Transfer(is_cache), None)
                    }
                    // the runner said why
                    (_, _) => (Ran::Transfer(is_cache), None),
                }
            }
            None => (Ran::Transfer(false), None),
        }
    }

    fn checkout(&mut self, section: &str, c: &Checkout, env: &[(String, String)], timeout: Option<Duration>) -> Ran {
        let deadline = timeout.map(|t| Instant::now() + t);
        let left = |d: Option<Instant>| d.map(|d| d.saturating_duration_since(Instant::now()));
        let ws = self.job.workspace.clone();
        self.line(&format!("Fetching {} ({}) from {}", c.git_ref, &c.sha[..c.sha.len().min(12)], c.url));
        // the forge's URLs only (its other projects too: submodules): git-lfs
        // sends it on every request, and a presigned store URL refuses a second
        // authorization
        let ca = self.job_var("CI_SERVER_TLS_CA_FILE").filter(|_| c.url.starts_with("https://"));
        let ca_key = format!("http.{}.sslCAInfo", c.base.as_deref().unwrap_or(&c.url));
        let mut auth: Vec<(String, String)> = vec![
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            ("GIT_CONFIG_COUNT".into(), if ca.is_some() { "2" } else { "1" }.into()),
            ("GIT_CONFIG_KEY_0".into(), format!("http.{}.extraHeader", c.base.as_deref().unwrap_or(&c.url))),
            ("GIT_CONFIG_VALUE_0".into(), format!("Authorization: Basic {}", basic_auth(&self.job.token))),
        ];
        // the authority of the server's own TLS, for its URLs only
        if let Some(ca) = &ca {
            auth.extend([("GIT_CONFIG_KEY_1".into(), ca_key.clone()), ("GIT_CONFIG_VALUE_1".into(), ca.clone())]);
        }
        let depth: Vec<String> = c.depth.map(|d| vec![format!("--depth={d}")]).unwrap_or_default();
        let git = |args: &[&str], with_auth: bool| {
            let mut cmd = Command::new("git");
            // git 3 makes SHA-256 repositories with reftable refs by default: a
            // SHA-1 commit can't be fetched into one, and an older git of a later
            // step can't open it (variables, which a git older than them ignores)
            cmd.env("GIT_DEFAULT_HASH", "sha1").env("GIT_DEFAULT_REF_FORMAT", "files");
            cmd.args(args).current_dir(&ws).envs(env.iter().map(|(k, v)| (k, v)));
            // an image with git-lfs set up would fetch LFS files while checking
            // out, without the job's token: `git lfs pull` fetches them when asked
            cmd.env("GIT_LFS_SKIP_SMUDGE", "1");
            if with_auth {
                cmd.envs(auth.iter().map(|(k, v)| (k, v)));
            }
            cmd
        };
        let refspec = format!("+{}:refs/forgust/checkout", c.git_ref);
        let mut fetch: Vec<&str> = vec!["fetch", "--no-tags", "--quiet"];
        fetch.extend(depth.iter().map(String::as_str));
        let mut fetch_sha = fetch.clone();
        fetch.extend(["origin", refspec.as_str()]);
        fetch_sha.extend(["origin", c.sha.as_str()]);
        let checkout = ["-c", "advice.detachedHead=false", "checkout", "--quiet", "--force", c.sha.as_str()];
        // a SHA-256 repository fetches only into one: its commit ids say which
        // (the flag only then, so a git older than 2.29 still checks out SHA-1)
        let init: &[&str] = if c.sha.len() == 64 { &["init", "--quiet", "--object-format=sha256", "."] } else { &["init", "--quiet", "."] };
        let remote: &[&str] = &["remote", "add", "origin", c.url.as_str()];
        // the runner's copy of its mirror is the repository: nothing to fetch
        let seeded = self.take_seed();
        let mut setup: Vec<&[&str]> = if seeded { vec![remote] } else { vec![init, remote] };
        // kept in the repository: the steps' own git commands reach the server too
        let trust = ca.as_deref().map(|ca| ["config", ca_key.as_str(), ca]);
        setup.extend(trust.as_ref().map(|t| t.as_slice()));
        for args in setup {
            match self.spawn(git(args, false), left(deadline), section, false) {
                Ran::Exit(0) => {}
                Ran::NotFound if self.job.checkout_helper => {
                    return self.checkout_in_helper(section, c, seeded, ca.as_deref(), env, deadline);
                }
                Ran::NotFound => {
                    self.line("\x1b[31;1m`git` isn't in this image: use an image with git, or `checkout: false`\x1b[0m");
                    return Ran::NotFound;
                }
                other => return other,
            }
        }
        if seeded {
            self.line("The commit came from the runner's mirror of the repository");
        } else {
            match self.spawn(git(&fetch, true), left(deadline), section, false) {
                Ran::Exit(0) => {}
                // the branch is gone (merged and deleted since the pipeline started):
                // the commit itself, which the pipeline keeps fetchable
                Ran::Exit(_) if !self.canceled => match self.spawn(git(&fetch_sha, true), left(deadline), section, false) {
                    Ran::Exit(0) => {}
                    other => return other,
                },
                other => return other,
            }
        }
        let ran = match self.spawn(git(&checkout, false), left(deadline), section, false) {
            // the ref moved on since the pipeline started: fetch the commit itself
            Ran::Exit(code) if code != 0 && !self.canceled => match self.spawn(git(&fetch_sha, true), left(deadline), section, false) {
                Ran::Exit(0) => self.spawn(git(&checkout, false), left(deadline), section, false),
                other => other,
            },
            other => other,
        };
        if !matches!(ran, Ran::Exit(0)) {
            return ran;
        }
        if let Some(sub) = c.submodules {
            let recursive = sub == forgust_runner_protocol::job::Submodules::Recursive;
            let mut sync = vec!["submodule", "sync"];
            let mut update = vec!["submodule", "update", "--init", "--force"];
            if recursive {
                sync.push("--recursive");
                update.push("--recursive");
            }
            for args in [sync, update] {
                match self.spawn(git(&args, true), left(deadline), section, false) {
                    Ran::Exit(0) => {}
                    other => return other,
                }
            }
        }
        if !c.lfs {
            return ran;
        }
        // the LFS files of the commit: git-lfs reads the same header
        if !matches!(self.spawn(git(&["lfs", "version"], false), left(deadline), section, false), Ran::Exit(0)) {
            self.line("\x1b[31;1m`git lfs` isn't in this image: use an image with git-lfs, or drop `lfs: true`\x1b[0m");
            return Ran::Exit(1);
        }
        // without git-lfs's filters in the repository (an image where `git lfs
        // install` never ran), `git lfs pull` fetches but leaves the pointers
        match self.spawn(git(&["lfs", "install", "--local", "--skip-smudge"], false), left(deadline), section, false) {
            Ran::Exit(0) => {}
            other => return other,
        }
        self.spawn(git(&["lfs", "pull"], true), left(deadline), section, false)
    }

    /// The checkout's git commands, run by the runner in its git image on
    /// the workspace: for an image without git. The same commands as the
    /// image's own git would run, as one script.
    fn checkout_in_helper(
        &mut self,
        section: &str,
        c: &Checkout,
        seeded: bool,
        ca: Option<&str>,
        env: &[(String, String)],
        deadline: Option<Instant>,
    ) -> Ran {
        use forgust_runner_protocol::job::Submodules;
        self.line("`git` isn't in this image: checking out in the runner's git image (the steps can't run git)");
        let base = c.base.as_deref().unwrap_or(&c.url);
        let mut helper: Vec<(String, String)> = vec![
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            ("GIT_DEFAULT_HASH".into(), "sha1".into()),
            ("GIT_DEFAULT_REF_FORMAT".into(), "files".into()),
            ("GIT_LFS_SKIP_SMUDGE".into(), "1".into()),
            ("GIT_CONFIG_KEY_0".into(), format!("http.{base}.extraHeader")),
            ("GIT_CONFIG_VALUE_0".into(), format!("Authorization: Basic {}", basic_auth(&self.job.token))),
            // the workspace belongs to the steps' user, the helper runs as root
            ("GIT_CONFIG_KEY_1".into(), "safe.directory".into()),
            ("GIT_CONFIG_VALUE_1".into(), "*".into()),
        ];
        let mut count = 2;
        if let Some(ca) = ca {
            let pem = match std::fs::read_to_string(ca) {
                Ok(p) => p,
                Err(e) => return Ran::Invalid(format!("can't read the server's CA file: {e}")),
            };
            helper.extend([
                ("GIT_CONFIG_KEY_2".into(), format!("http.{base}.sslCAInfo")),
                ("GIT_CONFIG_VALUE_2".into(), "/tmp/forgust-ca.pem".into()),
                ("FORGUST_CHECKOUT_CA".into(), pem),
            ]);
            count = 3;
        }
        helper.push(("GIT_CONFIG_COUNT".into(), count.to_string()));
        const PROXY: [&str; 6] = ["HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "http_proxy", "https_proxy", "no_proxy"];
        helper.extend(env.iter().filter(|(k, _)| PROXY.contains(&k.as_str())).cloned());

        let depth = c.depth.map(|d| format!(" --depth={d}")).unwrap_or_default();
        let (url, sha) = (sh_quote(&c.url), sh_quote(&c.sha));
        let refspec = sh_quote(&format!("+{}:refs/forgust/checkout", c.git_ref));
        let checkout = format!("git -c advice.detachedHead=false checkout --quiet --force {sha}");
        // `sh` is the container's PID 1, which ignores a signal it doesn't trap: a
        // cancel would wait out the grace. The commands run beside it, so the trap
        // runs at once (no `init`: Podman needs a binary of its own for it)
        let mut script = vec!["set -e".to_owned(), "trap 'exit 143' TERM".to_owned(), "(".to_owned()];
        if ca.is_some() {
            script.push("printf '%s' \"$FORGUST_CHECKOUT_CA\" > /tmp/forgust-ca.pem".into());
        }
        if !seeded {
            let object_format = if c.sha.len() == 64 { " --object-format=sha256" } else { "" };
            script.push(format!("git init --quiet{object_format} ."));
        }
        script.push(format!("git remote add origin {url}"));
        // kept in the repository, as the job sees it: a later step may install git
        // (the variables above win over it while the helper runs)
        if let Some(ca) = ca {
            script.push(format!("git config {} {}", sh_quote(&format!("http.{base}.sslCAInfo")), sh_quote(ca)));
        }
        if !seeded {
            script.push(format!("git fetch --no-tags --quiet{depth} origin {refspec} || git fetch --no-tags --quiet{depth} origin {sha}"));
        }
        script.push(format!("{checkout} || {{ git fetch --no-tags --quiet{depth} origin {sha} && {checkout}; }}"));
        if let Some(sub) = c.submodules {
            let recursive = if sub == Submodules::Recursive { " --recursive" } else { "" };
            script.push(format!("git submodule sync{recursive}"));
            script.push(format!("git submodule update --init --force{recursive}"));
        }
        if c.lfs {
            script.push(
                "git lfs version >/dev/null 2>&1 || { echo '`git lfs` isn'\"'\"'t in the runner'\"'\"'s git image: set [docker] git_image to one with git-lfs'; exit 1; }"
                    .into(),
            );
            script.push("git lfs install --local --skip-smudge".into());
            script.push("git lfs pull".into());
        }
        script.extend([") &".to_owned(), "wait $!".to_owned()]);
        let run = ContainerRun {
            entrypoint: Some("sh".into()),
            args: vec!["-c".into(), script.join("\n")],
            env: helper,
            ..ContainerRun::of(ContainerImage::Git)
        };
        let ran = self.container(run, section, action::Deadline(deadline));
        if matches!(ran, Ran::Exit(0))
            && let Some(u) = &self.user
            && let Err(e) = chown_tree(Path::new(&self.job.workspace), u.uid, u.gid)
        {
            self.line(&format!("\x1b[31;1mThe checkout can't be given to the job's user: {e}\x1b[0m"));
            return Ran::Exit(1);
        }
        ran
    }

    /// The repository the runner made from its mirror ([`agent::SEED_DIR`]),
    /// as the workspace's `.git`, given to the steps' user: once, for the
    /// first checkout, if the workspace has no `.git` yet. Whether it is.
    /// Unused, it goes: a later checkout never finds it.
    fn take_seed(&mut self) -> bool {
        if !std::mem::take(&mut self.job.seeded) {
            return false;
        }
        let ws = Path::new(&self.job.workspace);
        let (seed, git) = (ws.join(agent::SEED_DIR), ws.join(".git"));
        if git.exists() || std::fs::rename(&seed, &git).is_err() {
            let _ = std::fs::remove_dir_all(&seed);
            return false;
        }
        if let Some(u) = &self.user
            && let Err(e) = chown_tree(&git, u.uid, u.gid)
        {
            self.line(&format!("\x1b[33;1mThe runner's copy of the repository can't be given to the job's user ({e}): fetching\x1b[0m"));
            let _ = std::fs::remove_dir_all(&git);
            return false;
        }
        true
    }

    /// Run `cmd` to its end, its output going to the log (in the step's
    /// `section`, workflow commands read when `commands`); the masks it
    /// added stay for the rest of the job.
    fn spawn(&mut self, mut cmd: Command, timeout: Option<Duration>, section: &str, commands: bool) -> Ran {
        let log = StepLog::new(self.secrets.clone(), section.to_owned(), commands);
        let (reader, writer) = match std::io::pipe() {
            Ok(p) => p,
            Err(e) => return Ran::SpawnFailed(e),
        };
        let err_writer = match writer.try_clone() {
            Ok(w) => w,
            Err(e) => return Ran::SpawnFailed(e),
        };
        cmd.stdin(Stdio::null()).stdout(writer).stderr(err_writer).process_group(0);
        if let Some(u) = &self.user {
            let (uid, gid, groups) = (u.uid, u.gid, u.groups.clone());
            // SAFETY: between fork and exec only async-signal-safe calls, on data prepared before
            unsafe {
                cmd.pre_exec(move || {
                    if libc::setgroups(groups.len(), groups.as_ptr()) != 0 || libc::setgid(gid) != 0 || libc::setuid(uid) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ran::NotFound,
            Err(e) => return Ran::SpawnFailed(e),
        };
        // our copies of the pipe's write end go, so it ends with the step's processes
        drop(cmd);
        let pid = child.id() as libc::pid_t;

        // masks the step adds count as soon as they're read, drained or not
        let added = log.added();
        let (drained_tx, drained) = mpsc::channel::<()>();
        {
            let out = self.out.clone();
            let mut log = log;
            let mut reader = reader;
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 32 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => out.log(&log.push(&buf[..n])),
                    }
                }
                out.log(&log.finish());
                let _ = drained_tx.send(());
            });
        }
        // the waiter reports through the same channel as cancels, which wakes
        // the loop at once; through its own when the runner's messages ended
        let (exited_tx, exited) = mpsc::channel();
        let events = self.events.upgrade();
        std::thread::spawn(move || {
            let status = child.wait();
            let _ = match events {
                Some(tx) => tx.send(Ev::Exited(status)),
                None => exited_tx.send(Ev::Exited(status)),
            };
        });

        let deadline = timeout.map(|t| Instant::now() + t);
        let mut kill_at: Option<Instant> = None;
        let mut timed_out = false;
        let status = loop {
            let wake = [deadline.filter(|_| !timed_out), kill_at].into_iter().flatten().min();
            let ev = match next_by(&self.rx, wake) {
                Err(RecvTimeoutError::Disconnected) => next_by(&exited, wake),
                ev => ev,
            };
            match ev {
                Ok(Ev::Exited(s)) => break s,
                Ok(Ev::Cancel) if !self.canceled => {
                    self.canceled = true;
                    signal(pid, libc::SIGTERM);
                    kill_at = Some(Instant::now() + KILL_GRACE);
                }
                Ok(Ev::Fetched(_)) => self.stray_fetches = self.stray_fetches.saturating_sub(1),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                // the waiter always reports
                Err(RecvTimeoutError::Disconnected) => break Err(std::io::Error::other("the process can't be waited for")),
            }
            let now = Instant::now();
            if !timed_out && deadline.is_some_and(|d| now >= d) {
                timed_out = true;
                signal(pid, libc::SIGTERM);
                kill_at.get_or_insert(now + KILL_GRACE);
            }
            if kill_at.is_some_and(|k| now >= k) {
                signal(pid, libc::SIGKILL);
                kill_at = None;
            }
        };
        let _ = drained.recv_timeout(DRAIN);
        for v in added.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            self.secrets.add(v);
        }
        match status {
            _ if timed_out => Ran::TimedOut,
            Ok(s) => match (s.code(), s.signal()) {
                (Some(code), _) => Ran::Exit(code),
                (None, Some(sig)) => Ran::Signal(sig),
                (None, None) => Ran::Exit(1),
            },
            Err(e) => Ran::SpawnFailed(e),
        }
    }
}

/// The next event, by `at` if given.
fn next_by(rx: &mpsc::Receiver<Ev>, at: Option<Instant>) -> Result<Ev, RecvTimeoutError> {
    match at {
        Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
        None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
    }
}

/// What runtime expressions read, for one step.
struct RunScope<'a> {
    agent: &'a Agent,
    /// What `env.NAME` reads.
    env: &'a [(String, String)],
}

impl Scope for RunScope<'_> {
    fn get(&self, path: &[String]) -> Result<Val, EvalError> {
        let a = self.agent;
        let text = |s: &str| Val::Str(s.to_owned());
        let step = |id: &str| a.steps.get(id);
        Ok(match RuntimeRef::of(path)? {
            RuntimeRef::StepOutput { step: id, name } => {
                step(id).and_then(|s| s.outputs.iter().rev().find(|(k, _)| k == name)).map_or(Val::Null, |(_, v)| text(v))
            }
            RuntimeRef::StepOutcome(id) => step(id).map_or(Val::Null, |s| text(s.outcome)),
            RuntimeRef::StepConclusion(id) => step(id).map_or(Val::Null, |s| text(s.conclusion)),
            RuntimeRef::Env(name) => self.env.iter().rev().find(|(k, _)| k == name).map_or(Val::Null, |(_, v)| text(v)),
            RuntimeRef::Secret("GITHUB_TOKEN" | "FORGUST_TOKEN") | RuntimeRef::Token => text(&a.job.token),
            // the variable as the job got it (a file variable's content), never what a step wrote
            RuntimeRef::Secret(name) => match a.job.env.iter().rev().find(|e| e.name == name) {
                Some(e) if e.masked => text(&e.value),
                Some(_) => {
                    return Err(EvalError::Invalid(format!("`{name}` isn't a masked variable: read it as `vars.{name}` or `${name}`")));
                }
                None => Val::Null,
            },
            RuntimeRef::JobStatus => text(a.status()),
            RuntimeRef::RunnerOs => text("Linux"),
            RuntimeRef::RunnerArch => text(runner_arch()),
            RuntimeRef::RunnerTemp => text(&std::env::temp_dir().display().to_string()),
            RuntimeRef::RunnerToolCache => text(&tool_cache().display().to_string()),
            RuntimeRef::RunnerDebug => Val::Null,
            RuntimeRef::NeedsOutput { job, name } => a.job.needs.get(job).and_then(|n| n.outputs.get(name)).map_or(Val::Null, |v| text(v)),
            RuntimeRef::NeedsResult(job) => a.job.needs.get(job).map_or(Val::Null, |n| text(&n.result)),
        })
    }

    fn status(&self, f: &str) -> Result<Val, EvalError> {
        let status = self.agent.status();
        Ok(Val::Bool(match f {
            "success" => status == "success",
            "failure" => status == "failure",
            "cancelled" => status == "cancelled",
            _ => true,
        }))
    }
}

/// The `PATH` a step with `env` has: its own, else the image's.
fn path_of(env: &[(String, String)]) -> String {
    let set = env.iter().rev().find(|(k, _)| k == "PATH").map(|(_, v)| v.clone());
    set.or_else(|| std::env::var("PATH").ok()).unwrap_or_else(|| "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into())
}

/// What GitHub's runner sets for every step: the workspace, and the runner's.
fn runner_vars(workspace: &str) -> Vec<(String, String)> {
    let temp = std::env::temp_dir().display().to_string();
    vec![
        ("GITHUB_WORKSPACE".into(), workspace.to_owned()),
        ("RUNNER_OS".into(), "Linux".into()),
        ("RUNNER_ARCH".into(), runner_arch().into()),
        ("RUNNER_TEMP".into(), temp),
        ("RUNNER_TOOL_CACHE".into(), tool_cache().display().to_string()),
    ]
}

/// `runner.arch`, as GitHub names it.
fn runner_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "X64",
        "aarch64" => "ARM64",
        "arm" => "ARM",
        "x86" => "X86",
        other => other,
    }
}

/// Where setup actions keep the tools they install.
fn tool_cache() -> PathBuf {
    std::env::temp_dir().join("forgust-tool-cache")
}

/// Signal a step's whole process group.
fn signal(pgid: libc::pid_t, sig: libc::c_int) {
    // SAFETY: kill(2) with a negative pid only sends a signal
    unsafe {
        libc::kill(-pgid, sig);
    }
}

/// Where file variables' contents are written.
fn variables_dir() -> PathBuf {
    std::env::temp_dir().join("forgust-variables")
}

/// Where a file variable's content is written.
fn variable_file(name: &str) -> PathBuf {
    variables_dir().join(file_name(name))
}

/// A file variable's file name: its name, with anything but letters, digits
/// and `_` replaced (CI variable names are those already).
fn file_name(name: &str) -> String {
    let n: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if n.is_empty() { "_".into() } else { n }
}

/// A log section's first line: its marker, then its title.
fn section_start(name: &str, title: &str, collapsed: bool) -> String {
    let options = if collapsed { "[collapsed=true]" } else { "" };
    format!("section_start:{}:{name}{options}\r\x1b[0K{title}\n", unix())
}

fn section_end(name: &str) -> String {
    format!("section_end:{}:{name}\r\x1b[0K\n", unix())
}

fn unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `path` and everything in it (links themselves, not what they lead to)
/// to `uid`:`gid`.
fn chown_tree(path: &Path, uid: u32, gid: u32) -> std::io::Result<()> {
    std::os::unix::fs::lchown(path, Some(uid), Some(gid))?;
    if std::fs::symlink_metadata(path)?.is_dir() {
        for e in std::fs::read_dir(path)? {
            chown_tree(&e?.path(), uid, gid)?;
        }
    }
    Ok(())
}

/// `s` as one word of a POSIX shell script.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// `gitlab-ci-token:<token>` in base64, as git sends it.
fn basic_auth(token: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = format!("gitlab-ci-token:{token}");
    let mut out = String::new();
    for chunk in input.as_bytes().chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn basic_auth_is_base64() {
        // printf 'gitlab-ci-token:abc' | base64
        assert_eq!(super::basic_auth("abc"), "Z2l0bGFiLWNpLXRva2VuOmFiYw==");
        assert_eq!(super::basic_auth("ab"), "Z2l0bGFiLWNpLXRva2VuOmFi");
    }

    #[test]
    fn file_variables_get_a_plain_file_name() {
        assert_eq!(super::file_name("KUBECONFIG"), "KUBECONFIG");
        assert_eq!(super::file_name("../etc/passwd"), "___etc_passwd");
        assert_eq!(super::file_name(""), "_");
    }
}
