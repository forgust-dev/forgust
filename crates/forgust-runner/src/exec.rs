//! `forgust-runner exec`: a job of a workflow, run here in Docker as a
//! runner would, on the working tree as it is (what isn't committed too),
//! without a server.
//!
//! The working tree becomes a commit in a repository of its own, which only
//! borrows the objects of the user's: theirs, its index and its refs are
//! read, never written. The job checks that commit out, so what it does to
//! its files stays in its container.
//!
//! What only a server can do is said, never skipped silently: actions of git
//! repositories stop it, artifacts are left out with a notice.

use std::collections::HashMap;
use std::future::Future;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, bail};
use forgust_runner_protocol::job::{EnvVar, Image, Job, JobId, Need, PinKind, ProjectRef, StepKind};
use forgust_runner_protocol::log;
use forgust_runner_protocol::message::Outcome;
use forgust_runner_protocol::transfer::scoped_cache_key;
use forgust_workflows::hash_files::HashFiles;
use forgust_workflows::model::MergeRequestAction;
use forgust_workflows::{Context, Event, GitRef, PlannedJob, Workflow};
use sha2::{Digest, Sha256};

use crate::agent_session::Shared;
use crate::config::{Cache, Config, Docker, Git};
use crate::docker::DockerExecutor;
use crate::executor::{Cancel, Executor, JobEvent, JobResult, Log};
use crate::mirror::{Seed, git_command, init_args, seed_refspec};

/// Stands for the server where a URL is needed: never resolves (RFC 2606).
const NO_SERVER: &str = "https://forgust-runner-exec.invalid";

#[derive(Debug, clap::Args)]
pub struct Args {
    /// The workflow, e.g. .forgust/workflows/ci.yml
    pub file: PathBuf,
    /// The job: its key in `jobs:`, or its name (`build (x86_64)`, for one of a matrix).
    /// Not needed when the workflow has one job.
    #[arg(long)]
    pub job: Option<String>,
    /// The event the pipeline would be for.
    #[arg(long, value_enum, default_value_t = EventName::Push)]
    pub event: EventName,
    /// The target branch, for `--event merge-request`.
    #[arg(long, default_value = "main")]
    pub target: String,
    /// An input of a manual run, NAME=VALUE (repeatable; with `--event manual`).
    #[arg(long = "input", value_name = "NAME=VALUE", value_parser = pair)]
    pub inputs: Vec<(String, String)>,
    /// A CI/CD variable, NAME=VALUE (repeatable).
    #[arg(long = "var", value_name = "NAME=VALUE", value_parser = pair)]
    pub vars: Vec<(String, String)>,
    /// A masked CI/CD variable, whose value is read from this environment's variable of that
    /// name (repeatable).
    #[arg(long = "secret", value_name = "NAME")]
    pub secrets: Vec<String>,
    /// Run the job in this image instead of its own.
    #[arg(long)]
    pub image: Option<String>,
    /// The step agent; `forgust-runner-agent` next to this binary by default.
    #[arg(long, env = "FORGUST_RUNNER_DOCKER__AGENT")]
    pub agent: Option<PathBuf>,
    /// Where caches are kept between runs, in a `forgust-runner-exec` folder of their own; the
    /// user's cache folder by default.
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum EventName {
    Push,
    MergeRequest,
    Manual,
}

fn pair(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.to_owned(), v.to_owned())),
        _ => Err("expected NAME=VALUE".into()),
    }
}

/// Run the job `args` names, its log on stdout, until it ends or `stop`
/// resolves: the exit code to leave with (the job's own when a script
/// failed it).
pub async fn exec(args: Args, stop: impl Future<Output = ()>) -> Result<i32> {
    if !args.inputs.is_empty() && args.event != EventName::Manual {
        bail!("`--input` is for a manual run: add `--event manual`");
    }
    let source = std::fs::read_to_string(&args.file).with_context(|| format!("reading the workflow {}", args.file.display()))?;
    let wf = forgust_workflows::parse(&source, &args.file.display().to_string()).map_err(|e| anyhow::anyhow!("{e}"))?;
    let folder = std::path::absolute(&args.file)?;
    let tree = WorkingTree::read(folder.parent().unwrap_or(Path::new("/")))?;
    let ctx = context(&args, &wf, &tree);
    let jobs = forgust_workflows::plan(&wf, &ctx).map_err(|e| anyhow::anyhow!("{e}"))?;
    let planned = choose(&wf, &jobs, args.job.as_deref())?.clone();
    let secrets = secrets(&args.secrets, |name| std::env::var(name).ok())?;

    // a folder of its own: the runner makes it private, and removes what's
    // old in it
    let cache_dir = match &args.cache_dir {
        Some(d) => std::path::absolute(d)?,
        None => user_cache_dir()?,
    }
    .join("forgust-runner-exec");
    std::fs::create_dir_all(&cache_dir).with_context(|| format!("creating {}", cache_dir.display()))?;
    // one at a time: a start removes what an earlier one left half done, here
    // and in Docker
    let lock = std::fs::File::create(cache_dir.join(".exec-lock")).context("locking the cache folder")?;
    let mut stop = std::pin::pin!(stop);
    let mut waiting = false;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("locking {} (another folder: `--cache-dir`)", cache_dir.display()));
            }
        }
        if !std::mem::replace(&mut waiting, true) {
            eprintln!("Another `forgust-runner exec` runs with {}: waiting for it", cache_dir.display());
        }
        tokio::select! {
            () = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
            () = &mut stop => return Ok(130),
        }
    }
    // no runner of a server has a negative id: the engine may serve one too
    let id = -id_of(cache_dir.as_os_str().as_encoded_bytes());
    let project = id_of(tree.root.as_os_str().as_encoded_bytes());

    let (job, notices) = local_job(planned, &jobs, &args, &ctx, &tree, secrets, (id, project))?;
    println!(
        "Running `{}` on {} at {}{}",
        job.name,
        tree.root.display(),
        &tree.sha[..12],
        if tree.changed { ", with what isn't committed" } else { "" }
    );
    for n in notices {
        println!("\x1b[33;1m{n}\x1b[0m");
    }

    let cfg = Config {
        url: NO_SERVER.into(),
        ca_file: None,
        runner_id: id,
        key_file: PathBuf::new(),
        name: "exec".into(),
        // nothing ahead for a next job: there is none
        docker: Docker { slots: 1, agent: args.agent, warm_idle_secs: 0, ..Docker::default() },
        shell: Default::default(),
        cache: Cache { dir: Some(cache_dir), shared: false, ..Cache::default() },
        git: Git { mirror_max_size_mb: 0, ..Git::default() },
        node_dir: None,
        microvm: Default::default(),
    };
    let shared = Shared::new(&cfg)?;
    let local = shared.local.clone();
    // first: without Docker there is nothing to prepare for
    let executor = DockerExecutor::connect_with(&cfg, shared).await?;
    let checkout = job.steps.iter().find_map(|s| match &s.kind {
        StepKind::Checkout(c) => Some(c.depth),
        _ => None,
    });
    if let Some(depth) = checkout {
        let seed = tree.seed(depth).context("preparing the job's repository")?;
        *local.lock().unwrap_or_else(|e| e.into_inner()) = Some(seed);
    }
    let result = run(&executor, job, stop).await;
    executor.clear().await;
    Ok(report(&result))
}

/// Run `job`, its log on stdout; `stop` cancels it.
async fn run(executor: &DockerExecutor, job: Job, stop: impl Future<Output = ()>) -> JobResult {
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (cancel, canceled) = tokio::sync::watch::channel(false);
    let log = Log::new(job.id, tx);
    let mut running = executor.run(job, log, Cancel(canceled));
    let mut out = Printer::default();
    let mut stop = std::pin::pin!(stop);
    let mut stopping = false;
    let result = loop {
        tokio::select! {
            // what it said before it ended first
            biased;
            Some(e) = events.recv() => if let JobEvent::Log(_, bytes) = e {
                out.print(&bytes);
            },
            r = &mut running => break r,
            () = &mut stop, if !stopping => {
                stopping = true;
                let _ = cancel.send(true);
            }
        }
    };
    while let Ok(e) = events.try_recv() {
        if let JobEvent::Log(_, bytes) = e {
            out.print(&bytes);
        }
    }
    out.end();
    result
}

/// Say how the job ended: the exit code to leave with.
fn report(r: &JobResult) -> i32 {
    match r.outcome {
        Outcome::Success => {
            println!("\x1b[32;1mJob succeeded\x1b[0m");
            for (name, value) in &r.outputs {
                println!("  {name}={value}");
            }
            0
        }
        Outcome::Canceled => {
            println!("\x1b[33;1mJob canceled\x1b[0m");
            130
        }
        Outcome::Failed => {
            let code = r.exit_code.filter(|c| (1..=255).contains(c));
            match code {
                Some(c) => println!("\x1b[31;1mJob failed: exit code {c}\x1b[0m"),
                None => println!("\x1b[31;1mJob failed\x1b[0m"),
            }
            code.unwrap_or(1)
        }
    }
}

/// Prints a job's log without its times and section marks.
#[derive(Default)]
struct Printer {
    /// The last line's newline, held back: the next piece may continue it.
    newline: bool,
}

impl Printer {
    fn text(&mut self, piece: &str) -> String {
        let mut out = String::new();
        for line in piece.split_inclusive('\n') {
            let (continues, content) = log::decode(line).map_or((false, line), |l| (l.continues, l.content));
            // `section_start:<time>:<name>\r\x1b[0K<title>`, and an end without a title
            let content = match content.split_once("\r\x1b[0K") {
                Some((mark, "\n" | "")) if mark.starts_with("section_") => continue,
                Some((mark, title)) if mark.starts_with("section_") => title,
                _ => content,
            };
            if self.newline && !continues {
                out.push('\n');
            }
            out.push_str(content.strip_suffix('\n').unwrap_or(content));
            self.newline = content.ends_with('\n');
        }
        out
    }

    fn print(&mut self, bytes: &[u8]) {
        let text = self.text(&String::from_utf8_lossy(bytes));
        let mut out = std::io::stdout().lock();
        // a closed pipe (`| head`) doesn't stop the job: it still cleans up
        let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
    }

    fn end(&mut self) {
        if std::mem::take(&mut self.newline) {
            println!();
        }
    }
}

/// A positive number of `bytes`' own.
fn id_of(bytes: &[u8]) -> i64 {
    let d = Sha256::digest(bytes);
    let n = d.iter().take(6).fold(0i64, |n, b| n << 8 | i64::from(*b));
    n + 1
}

fn user_cache_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let base = base.or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")));
    base.context("neither XDG_CACHE_HOME nor HOME is set: say where caches go with `--cache-dir`")
}

/// The values of the secrets `names`, from the environment.
fn secrets(names: &[String], read: impl Fn(&str) -> Option<String>) -> Result<Vec<(String, String)>> {
    names
        .iter()
        .map(|n| {
            let value = read(n).with_context(|| format!("`--secret {n}`: the variable {n} isn't set in this environment"))?;
            Ok((n.clone(), value))
        })
        .collect()
}

/// What the pipeline would be for.
fn context(args: &Args, wf: &Workflow, tree: &WorkingTree) -> Context {
    let git_ref = GitRef::Branch(tree.branch.clone());
    let merge_request = args.event == EventName::MergeRequest;
    let event = match args.event {
        EventName::Push => Event::Push { git_ref: git_ref.clone(), changed: None },
        EventName::MergeRequest => {
            Event::MergeRequest { target_branch: args.target.clone(), action: MergeRequestAction::Opened, changed: None }
        }
        EventName::Manual => Event::Manual,
    };
    Context {
        event,
        git_ref,
        sha: tree.sha.clone(),
        repository: tree.repository.clone(),
        server_url: tree.server.clone(),
        clone_url: tree.url.clone(),
        actor: std::env::var("USER").unwrap_or_default(),
        vars: args.vars.iter().cloned().collect(),
        // named in `vars.X`, it's an error, as on the server
        unread_vars: args.secrets.iter().cloned().collect(),
        inputs: args.inputs.iter().cloned().collect(),
        base_ref: merge_request.then(|| args.target.clone()),
        head_ref: merge_request.then(|| tree.branch.clone()),
        runs_on_images: forgust_workflows::plan::default_runs_on_images(),
        files: if wf.jobs.values().any(|j| j.exists.is_some()) {
            Ok(tree.files.iter().map(|(path, _)| path.clone()).collect())
        } else {
            Err("no job asks for them".into())
        },
    }
}

/// The one of `wf`'s planned `jobs` that `name` names (by key or by name), or
/// the only one.
fn choose<'a>(wf: &Workflow, jobs: &'a [PlannedJob], name: Option<&str>) -> Result<&'a PlannedJob> {
    let list = |jobs: &mut dyn Iterator<Item = &PlannedJob>| jobs.map(|j| format!("`{}`", j.name)).collect::<Vec<_>>().join(", ");
    let found: Vec<&PlannedJob> = match name {
        None => jobs.iter().collect(),
        Some(n) => match jobs.iter().find(|j| j.name == n) {
            Some(j) => vec![j],
            None => jobs.iter().filter(|j| j.key == n).collect(),
        },
    };
    match (found.as_slice(), name) {
        ([one], _) => Ok(one),
        ([], Some(n)) if wf.jobs.contains_key(n) => {
            bail!("the job `{n}` doesn't run for this event (its `if:`, `exists:` or a job it needs): see `--event`, `--var` and `--input`")
        }
        ([], Some(n)) => bail!("the workflow has no job `{n}`: {}", list(&mut jobs.iter())),
        ([], None) => bail!("no job of the workflow runs for this event: see `--event`, `--var` and `--input`"),
        (several, _) => bail!("say which job to run with `--job`: {}", list(&mut several.iter().copied())),
    }
}

/// `planned` as the runner takes it, with what the server would add, and
/// what to tell of the parts it leaves out.
fn local_job(
    mut planned: PlannedJob,
    jobs: &[PlannedJob],
    args: &Args,
    ctx: &Context,
    tree: &WorkingTree,
    secrets: Vec<(String, String)>,
    (id, project): (i64, i64),
) -> Result<(Job, Vec<String>)> {
    let mut notices = Vec::new();
    if let Some(name) = &args.image {
        planned.image = Some(Image::new(name));
    }
    if planned.image.is_none() {
        bail!("the job `{}` has no image: it runs on a host runner's shell; give it one here with `--image`", planned.name);
    }
    // what the server signs or reads when the job starts
    let given = |name: &str| secrets.iter().chain(&args.vars).any(|(n, _)| n == name);
    let own = planned.id_tokens.iter().map(|(name, _)| name).chain(planned.secrets.iter().map(|s| &s.name));
    let missing: Vec<&str> = own.map(String::as_str).filter(|n| !given(n)).collect();
    if !missing.is_empty() {
        bail!("the server gives the job {}: set each here, with `--secret NAME`", missing.join(", "));
    }
    for (reference, _, kind) in planned.steps.iter().filter_map(|s| s.kind.pin()) {
        if kind == PinKind::Action {
            bail!("the job uses `{reference}`, an action the server fetches: `exec` can't run it");
        }
    }
    if planned.steps.iter().filter(|s| matches!(s.kind, StepKind::Checkout(_))).count() > 1 {
        bail!("the job checks out more than once: `exec` has the working tree alone");
    }

    if let Some(e) = &planned.environment {
        notices.push(format!("The job deploys to `{}`: its steps run for real, no deployment is recorded", e.name));
    }
    planned.steps.retain(|s| match &s.kind {
        StepKind::DownloadArtifacts { from } => {
            let from: Vec<String> = from.iter().map(|f| format!("`{}`", f.name)).collect();
            notices.push(format!("Without the artifacts of {}: the job has the working tree's files alone", from.join(", ")));
            false
        }
        StepKind::UploadArtifacts(_) => {
            notices.push("The job's artifacts and reports are not kept".into());
            false
        }
        _ => true,
    });
    for step in &mut planned.steps {
        match &mut step.kind {
            StepKind::RestoreCache(c) | StepKind::SaveCache(c) => {
                if let Some((_, files)) = planned.cache_files.iter().find(|(id, _)| *id == step.id) {
                    let hash = tree.hash(files)?;
                    c.key = if c.key.is_empty() { hash } else { format!("{}-{hash}", c.key) };
                }
                c.key = scoped_cache_key(&c.key, false);
            }
            // the working tree has their content already, where the user has it
            StepKind::Checkout(c) => c.lfs = false,
            _ => {}
        }
    }

    // as if they had passed, without outputs
    let needs = jobs
        .iter()
        .filter(|j| planned.needs.contains(&j.name))
        .map(|j| (j.key.clone(), Need { result: "success".into(), outputs: Default::default() }))
        .collect();
    let mut env = variables(ctx, &planned.name);
    // as the server says it: an index only for a job of a matrix
    env.push(plain("CI_NODE_TOTAL", &planned.node.map_or(1, |(_, total)| total).to_string()));
    env.extend(planned.node.map(|(index, _)| plain("CI_NODE_INDEX", &index.to_string())));
    env.append(&mut planned.env);
    env.extend(args.vars.iter().map(|(n, v)| plain(n, v)));
    env.extend(args.inputs.iter().filter(|(n, _)| !n.contains('-')).map(|(n, v)| plain(n, v)));
    env.extend(secrets.into_iter().map(|(name, value)| EnvVar { name, value, masked: true, file: false }));
    planned.env = env;

    let project = ProjectRef { id: project, path: ctx.repository.clone() };
    // no server takes it: a value of its own, as a job's token is masked
    let token = hex::encode(rand::random::<[u8; 16]>());
    let mut job = planned.into_job(JobId(id), id, project, token);
    job.needs = needs;
    Ok((job, notices))
}

fn plain(name: &str, value: &str) -> EnvVar {
    EnvVar { name: name.to_owned(), value: value.to_owned(), masked: false, file: false }
}

/// The variables a server's job has that make sense here.
fn variables(ctx: &Context, job: &str) -> Vec<EnvVar> {
    let mut env = vec![
        plain("CI", "true"),
        plain("GITHUB_ACTIONS", "true"),
        plain("GITHUB_JOB", job),
        plain("CI_JOB_NAME", job),
        plain("CI_COMMIT_SHA", &ctx.sha),
        plain("CI_COMMIT_SHORT_SHA", &ctx.sha[..8]),
        plain("CI_COMMIT_REF_NAME", ctx.git_ref.short()),
        plain("CI_PROJECT_PATH", &ctx.repository),
        plain("CI_SERVER_URL", &ctx.server_url),
    ];
    match &ctx.event {
        Event::MergeRequest { target_branch, .. } => {
            env.push(plain("CI_PIPELINE_SOURCE", "merge_request_event"));
            env.push(plain("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", ctx.git_ref.short()));
            env.push(plain("CI_MERGE_REQUEST_TARGET_BRANCH_NAME", target_branch));
        }
        e => {
            env.push(plain("CI_PIPELINE_SOURCE", if *e == Event::Manual { "web" } else { "push" }));
            env.push(plain("CI_COMMIT_BRANCH", ctx.git_ref.short()));
        }
    }
    env.extend(ctx.github().fields().into_iter().map(|(k, v)| plain(&format!("GITHUB_{}", k.to_ascii_uppercase()), &v)));
    env
}

/// The user's working tree, as a commit.
struct WorkingTree {
    root: PathBuf,
    /// The repository that has the commit: bare, with the user's objects as
    /// its alternates.
    repo: tempfile::TempDir,
    sha: String,
    /// It isn't the user's last commit: something isn't committed.
    changed: bool,
    branch: String,
    /// `origin`'s, without credentials.
    url: String,
    server: String,
    /// `group/project`
    repository: String,
    /// The commit's files, and their objects.
    files: Vec<(String, String)>,
}

impl WorkingTree {
    /// Of the repository `folder` is in.
    fn read(folder: &Path) -> Result<Self> {
        let user = |dir: &Path, args: &[&str]| git(Command::new("git").current_dir(dir), args, None);
        let line = |args: &[&str]| user(folder, args).map(|out| String::from_utf8_lossy(&out).trim_end_matches('\n').to_owned());
        let root = PathBuf::from(line(&["rev-parse", "--show-toplevel"]).context("the workflow isn't in a git repository's working tree")?);
        let path = |name: &str| Ok::<_, anyhow::Error>(folder.join(line(&["rev-parse", "--git-path", name])?));
        let head = line(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).ok();
        let branch = line(&["symbolic-ref", "--quiet", "--short", "HEAD"]).unwrap_or_else(|_| "HEAD".into());
        let sha256 = line(&["rev-parse", "--show-object-format"])? == "sha256";
        let remote = line(&["remote", "get-url", "origin"]).ok();
        let (url, server, repository) = origin(remote.as_deref(), &root);

        let repo = tempfile::Builder::new().prefix("forgust-exec-").tempdir()?;
        let own = |args: &[&str], input: Option<&[u8]>| git(&mut private(repo.path(), Some(&root)), args, input);
        git(&mut private(repo.path(), None), &init_args(sha256, true), None)?;
        let info = repo.path().join("objects/info");
        std::fs::create_dir_all(&info)?;
        let objects = path("objects")?.canonicalize().context("finding the repository's objects")?;
        std::fs::write(info.join("alternates"), [objects.as_os_str().as_encoded_bytes(), b"\n"].concat())?;
        let shallow = path("shallow")?;
        if shallow.exists() {
            std::fs::copy(&shallow, repo.path().join("shallow"))?;
        }

        // submodules at the commits the index has, then the files, by the
        // user's own rules of what is ignored
        let staged = user(&root, &["ls-files", "-s", "-z"])?;
        let links: Vec<u8> = staged.split_inclusive(|b| *b == 0).filter(|e| e.starts_with(b"160000 ")).flatten().copied().collect();
        own(&["update-index", "-z", "--index-info"], Some(&links))?;
        let listed = user(&root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?;
        let mut seen = HashMap::new();
        let files: Vec<u8> = listed
            .split_inclusive(|b| *b == 0)
            // submodules, and other repositories, are folders; what was in a
            // folder a link replaced is gone
            .filter(|e| {
                let name: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(e.strip_suffix(b"\0").unwrap_or(e));
                let name = Path::new(name);
                !root.join(name).symlink_metadata().is_ok_and(|m| m.is_dir()) && !beyond_a_link(&root, name, &mut seen)
            })
            .flatten()
            .copied()
            .collect();
        own(&["update-index", "-z", "--add", "--remove", "--stdin"], Some(&files))?;
        let text = |out: Vec<u8>| String::from_utf8_lossy(&out).trim().to_owned();
        let tree = text(own(&["write-tree"], None)?);
        let committed = head.as_ref().and_then(|h| own(&["rev-parse", &format!("{h}^{{tree}}")], None).ok()).map(text);
        let changed = committed.as_deref() != Some(tree.as_str());
        let sha = match &head {
            Some(h) if !changed => h.clone(),
            _ => {
                let mut commit = vec!["commit-tree", tree.as_str(), "-m", "Working tree"];
                commit.extend(head.iter().flat_map(|h| ["-p", h.as_str()]));
                text(own(&commit, None)?)
            }
        };
        let files = String::from_utf8_lossy(&own(&["ls-tree", "-r", "-z", &sha], None)?)
            .split_terminator('\0')
            .filter_map(|e| {
                let (meta, path) = e.split_once('\t')?;
                Some((path.to_owned(), meta.rsplit(' ').next()?.to_owned()))
            })
            .collect();
        Ok(Self { root, repo, sha, changed, branch, url, server, repository, files })
    }

    /// The commit at `depth` (all of its history without one), as the
    /// repository the job starts from.
    fn seed(&self, depth: Option<u32>) -> Result<Seed> {
        let dir = tempfile::Builder::new().prefix("forgust-exec-").tempdir()?;
        let own = |args: &[&str]| git(private(&dir.path().join(".git"), None).current_dir(dir.path()), args, None);
        own(&init_args(self.sha.len() == 64, false))?;
        git(&mut private(self.repo.path(), None), &["config", "uploadpack.allowAnySHA1InWant", "true"], None)?;
        let depth = depth.map(|d| format!("--depth={d}"));
        let from = format!("file://{}", self.repo.path().display());
        let refspec = seed_refspec(&self.sha);
        let mut fetch = vec!["fetch", "--no-tags", "--quiet", "--no-write-fetch-head", "--update-shallow"];
        fetch.extend(depth.as_deref());
        fetch.extend([from.as_str(), refspec.as_str()]);
        own(&fetch)?;
        Ok(Seed { dir })
    }

    /// A short hash of the files `patterns` match, for a cache key.
    fn hash(&self, patterns: &[String]) -> Result<String> {
        let patterns = HashFiles::new(patterns).map_err(anyhow::Error::msg)?;
        let mut h = Sha256::new();
        for (path, object) in self.files.iter().filter(|(p, _)| patterns.is_match(p)) {
            h.update(format!("{path}\0{object}\0"));
        }
        Ok(hex::encode(&h.finalize()[..8]))
    }
}

/// The clone URL (without credentials), the server and the project's path,
/// from `origin`'s URL; made up without one.
fn origin(remote: Option<&str>, root: &Path) -> (String, String, String) {
    let project = |path: &str| path.trim_matches('/').trim_end_matches(".git").to_owned();
    if let Some(remote) = remote {
        if let Ok(mut url) = reqwest::Url::parse(remote)
            && let Some(host) = url.host_str().map(str::to_owned)
        {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            let web = matches!(url.scheme(), "http" | "https");
            let server = if web { url.origin().ascii_serialization() } else { format!("https://{host}") };
            return (url.to_string(), server, project(url.path()));
        }
        // git@host:group/project.git
        if let Some((host, path)) = remote.split_once(':').filter(|(h, _)| !h.contains('/')) {
            let host = host.rsplit('@').next().unwrap_or(host);
            return (remote.to_owned(), format!("https://{host}"), project(path));
        }
    }
    let name = root.file_name().map_or("project".into(), |n| n.to_string_lossy().into_owned());
    (format!("{NO_SERVER}/local/{name}.git"), NO_SERVER.into(), format!("local/{name}"))
}

/// Git on a repository of ours: files go in as they are (no filters, no
/// LFS), whatever a hook's variables say.
fn private(git_dir: &Path, work_tree: Option<&Path>) -> Command {
    let mut c = git_command(Path::new("git"));
    for name in
        ["GIT_INDEX_FILE", "GIT_WORK_TREE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_PREFIX", "GIT_COMMON_DIR"]
    {
        c.env_remove(name);
    }
    c.env("GIT_DIR", git_dir);
    for who in ["AUTHOR", "COMMITTER"] {
        c.env(format!("GIT_{who}_NAME"), "forgust-runner exec").env(format!("GIT_{who}_EMAIL"), "exec@localhost");
    }
    if let Some(w) = work_tree {
        c.env("GIT_WORK_TREE", w).current_dir(w);
    }
    c
}

/// Whether one of the folders `path` is in, from `root`, is a link (`seen`:
/// those looked at already): git takes nothing beyond one.
fn beyond_a_link(root: &Path, path: &Path, seen: &mut HashMap<PathBuf, bool>) -> bool {
    let Some(folder) = path.parent().filter(|f| !f.as_os_str().is_empty()) else { return false };
    if let Some(known) = seen.get(folder) {
        return *known;
    }
    let link = root.join(folder).symlink_metadata().is_ok_and(|m| m.is_symlink()) || beyond_a_link(root, folder, seen);
    seen.insert(folder.to_owned(), link);
    link
}

/// What `git args` prints, given `input`.
fn git(command: &mut Command, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
    let name = args.first().copied().unwrap_or_default();
    let stdin = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    let mut child = command
        .args(args)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running `git` (is it installed?)")?;
    let to = child.stdin.take();
    // beside its output, which it may write (warnings) before it has read all
    let out = std::thread::scope(|s| {
        if let (Some(input), Some(mut to)) = (input, to) {
            // one that ended early says why itself
            s.spawn(move || to.write_all(input));
        }
        child.wait_with_output()
    })?;
    if !out.status.success() {
        bail!("`git {name}` failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, script: &str) {
        let ok = Command::new("sh")
            .args(["-ec", script])
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .envs(["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"].map(|n| (n, "t")))
            .status()
            .unwrap();
        assert!(ok.success(), "{script}");
    }

    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        sh(
            dir.path(),
            "git init -q -b main . && echo one > a.txt && echo gone > gone.txt && echo '*.log' > .gitignore
             git add . && git commit -qm one && echo two > a.txt && git commit -qam two
             git remote add origin https://me:s3cret@forge.example:8443/group/sub/app.git",
        );
        dir
    }

    fn args(extra: &[&str]) -> Args {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            args: Args,
        }
        <Cli as clap::Parser>::parse_from(["exec", "ci.yml"].iter().chain(extra)).args
    }

    #[test]
    fn a_clean_tree_is_its_commit() {
        let dir = repository();
        let t = WorkingTree::read(dir.path()).unwrap();
        assert!(!t.changed);
        assert_eq!(t.branch, "main");
        assert_eq!(t.files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), [".gitignore", "a.txt", "gone.txt"]);
        assert_eq!((t.url.as_str(), t.server.as_str()), ("https://forge.example:8443/group/sub/app.git", "https://forge.example:8443"));
        assert_eq!(t.repository, "group/sub/app");
    }

    /// What isn't committed goes in, what's ignored doesn't, and the user's
    /// repository stays as it was.
    #[test]
    fn a_changed_tree_is_a_commit_of_its_own() {
        let dir = repository();
        sh(dir.path(), "echo three > a.txt; rm gone.txt; mkdir -p d; echo new > 'd/n w.txt'; echo x > x.log; ln -s d link");
        let state = |what: &str| {
            let out = Command::new("sh").args(["-c", what]).current_dir(dir.path()).output().unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        let all = "git status --porcelain; git for-each-ref; find .git -type f | sort | xargs sha256sum";
        let before = state(all);
        let t = WorkingTree::read(dir.path().join("d").as_path()).unwrap();
        assert_eq!(state(all), before);
        assert!(t.changed);
        assert_eq!(t.files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), [".gitignore", "a.txt", "d/n w.txt", "link"]);

        let same = t.hash(&["a.txt".into()]).unwrap();
        assert_eq!(same, WorkingTree::read(dir.path()).unwrap().hash(&["a.txt".into()]).unwrap());
        assert_ne!(same, t.hash(&["**/*.txt".into()]).unwrap());

        // the job's repository stands alone, at the depth asked
        for (depth, commits) in [(Some(1), "1"), (None, "3")] {
            let seed = t.seed(depth).unwrap();
            sh(seed.dir.path(), &format!("test ! -e .git/objects/info/alternates; test $(git rev-list --count {}) = {commits}", t.sha));
            sh(seed.dir.path(), &format!("git checkout -q {}; test \"$(cat a.txt)\" = three; test ! -e gone.txt; test -L link", t.sha));
        }
    }

    /// A tracked folder replaced by a link: what was in it is gone.
    #[test]
    fn a_link_in_place_of_a_folder() {
        let dir = repository();
        sh(dir.path(), "mkdir -p d/in e && echo x > d/in/x && echo x > e/x && git add . && git commit -qm d && rm -r d && ln -s e d");
        let t = WorkingTree::read(dir.path()).unwrap();
        assert_eq!(t.files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), [".gitignore", "a.txt", "d", "e/x", "gone.txt"]);
    }

    /// Git warns of each file while it reads their list: both pipes fill.
    #[test]
    fn many_warnings_do_not_block() {
        let dir = repository();
        sh(
            dir.path(),
            "echo '* text=auto' > .gitattributes; mkdir many
             i=0; while [ $i -lt 6000 ]; do printf 'x\\r\\n' > many/a-file-with-a-rather-long-name-$i.txt; i=$((i+1)); done",
        );
        assert_eq!(WorkingTree::read(dir.path()).unwrap().files.len(), 6004);
    }

    #[test]
    fn a_repository_without_a_commit_works() {
        let dir = tempfile::tempdir().unwrap();
        sh(dir.path(), "git init -q -b trunk . && echo a > a");
        let t = WorkingTree::read(dir.path()).unwrap();
        assert!(t.changed && t.branch == "trunk" && t.files.len() == 1);
        assert!(t.repository.starts_with("local/"), "{}", t.repository);
        t.seed(Some(1)).unwrap();
        assert!(WorkingTree::read(Path::new("/")).err().unwrap().to_string().contains("isn't in a git repository"));
    }

    #[test]
    fn origins() {
        let root = Path::new("/home/me/app");
        let of = |u: &str| origin(Some(u), root);
        assert_eq!(
            of("git@forge.example:g/app.git"),
            ("git@forge.example:g/app.git".into(), "https://forge.example".into(), "g/app".into())
        );
        assert_eq!(of("ssh://git@forge.example:2222/g/app.git").1, "https://forge.example");
        assert_eq!(of("../elsewhere").2, "local/app");
        assert_eq!(origin(None, root).2, "local/app");
    }

    const WORKFLOW: &str = "
on: { push: {}, manual: { inputs: { level: { default: low } } } }
jobs:
  build: { image: alpine, steps: [{ run: make }], artifacts: { paths: [out] } }
  test:
    needs: [build]
    image: alpine
    matrix: { os: [a, b] }
    steps: [{ run: make test }]
  never: { image: alpine, if: github.event_name == 'manual', steps: [{ run: 'true' }] }
  host: { runs-on: [metal], steps: [{ run: 'true' }] }
  action: { image: alpine, steps: [{ uses: acme/lint@v1 }] }
  token: { image: alpine, id-tokens: { VAULT: { aud: x } }, steps: [{ run: 'true' }] }
";

    /// The job `name` as it would run, or why it can't.
    fn job(name: &str, extra: &[&str], secrets: &[(&str, &str)]) -> Result<(Job, Vec<String>), String> {
        let dir = repository();
        let tree = WorkingTree::read(dir.path()).unwrap();
        let args = args(extra);
        let wf = forgust_workflows::parse(WORKFLOW, "ci.yml").unwrap_or_else(|e| panic!("{e}"));
        let ctx = context(&args, &wf, &tree);
        let jobs = forgust_workflows::plan(&wf, &ctx).unwrap_or_else(|e| panic!("{e}"));
        let secrets = secrets.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        choose(&wf, &jobs, Some(name))
            .and_then(|j| local_job(j.clone(), &jobs, &args, &ctx, &tree, secrets, (-5, 7)))
            .map_err(|e| e.to_string())
    }

    #[test]
    fn a_job_is_chosen_by_key_or_name() {
        assert_eq!(job("test (a)", &[], &[]).unwrap().0.name, "test (a)");
        let several = job("test", &[], &[]).unwrap_err();
        assert!(several.contains("`test (a)`, `test (b)`"), "{several}");
        let none = job("tset", &[], &[]).unwrap_err();
        assert!(none.contains("no job `tset`") && none.contains("`build`"), "{none}");
        let not_now = job("never", &[], &[]).unwrap_err();
        assert!(not_now.contains("doesn't run for this event"), "{not_now}");
        assert!(job("never", &["--event", "manual"], &[]).is_ok());
    }

    #[test]
    fn what_only_a_server_does_is_said() {
        let (build, notices) = job("build", &[], &[]).unwrap();
        assert!(!build.steps.iter().any(|s| matches!(s.kind, StepKind::UploadArtifacts(_))));
        assert!(notices[0].contains("not kept"), "{notices:?}");
        let (test, notices) = job("test (a)", &[], &[]).unwrap();
        assert_eq!(test.needs["build"].result, "success");
        assert!(notices.iter().any(|n| n.contains("Without the artifacts of `build`")), "{notices:?}");
        assert!(job("host", &[], &[]).unwrap_err().contains("--image"));
        assert_eq!(job("host", &["--image", "alpine"], &[]).unwrap().0.image.unwrap().name, "alpine");
        assert!(job("action", &[], &[]).unwrap_err().contains("`acme/lint@v1`"));
        assert!(job("token", &[], &[]).unwrap_err().contains("VAULT"));
        assert!(job("token", &[], &[("VAULT", "x")]).is_ok());
    }

    #[test]
    fn variables_and_secrets() {
        let (job, _) = job("build", &["--var", "A=b=c"], &[("KEY", "hidden")]).unwrap();
        let var = |n: &str| job.env.iter().rev().find(|e| e.name == n).unwrap_or_else(|| panic!("{n}"));
        assert_eq!((var("A").value.as_str(), var("A").masked), ("b=c", false));
        assert_eq!((var("KEY").value.as_str(), var("KEY").masked), ("hidden", true));
        assert_eq!(var("GITHUB_REF").value, "refs/heads/main");
        assert_eq!(var("CI_COMMIT_BRANCH").value, "main");
        assert_eq!(var("CI_NODE_TOTAL").value, "1");
        let (shard, _) = super::tests::job("test (b)", &[], &[]).unwrap();
        for (name, value) in [("CI_NODE_INDEX", "2"), ("CI_NODE_TOTAL", "2")] {
            assert!(shard.env.iter().any(|e| e.name == name && e.value == value), "{name}");
        }
        assert!(secrets(&["NOPE".into()], |_| None).unwrap_err().to_string().contains("NOPE"));
    }

    #[test]
    fn the_log_reads_as_written() {
        let mut p = Printer::default();
        let t = "2026-12-07T19:51:06.000000Z";
        let start = format!("{t} 00O section_start:1:step[collapsed=true]\r\x1b[0KBuild\n{t} 00O 1%\n");
        assert_eq!(p.text(&start), "Build\n1%", "shown at once, its line still open");
        assert_eq!(p.text(&format!("{t} 00O+ 2%\n{t} 00E oops\n")), " 2%\noops");
        assert_eq!(p.text(&format!("{t} 00O section_end:1:step\r\x1b[0K\n{t} 00O end\n")), "\nend");
    }
}
