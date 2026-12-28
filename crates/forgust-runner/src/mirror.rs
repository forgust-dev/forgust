//! The projects' git mirrors on the runner host (RUN-13), in `[cache]
//! dir`'s `.mirrors`, one bare repository per clone URL.
//!
//! Before a job whose steps check out, the runner fetches what the mirror
//! lacks of the job's ref (at the checkout's depth), with the job's token
//! and its own `git`, then fetches the job's commit from the mirror into a
//! repository of its own, which goes into the job's workspace as
//! [`agent::SEED_DIR`]: the checkout then fetches nothing. A project's first
//! job fetches what its checkout would have; the next ones only what's new.
//! No job ever sees a mirror, so none can plant an object a later job of the
//! project (a protected branch's deploy) would check out; and a job is
//! seeded only after a fetch with its own token went through.
//!
//! Mirrors unused for `mirror_max_age_days` go, then the least recently
//! used past `mirror_max_size_mb`. Submodules and LFS files are still
//! fetched by the checkout. Without `git` on the runner's host, there are
//! no mirrors.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use forgust_runner_protocol::agent;
use forgust_runner_protocol::job::Checkout;
use forgust_runner_protocol::message::MirrorsUsage;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::config;
use crate::executor::Log;

/// In a mirror: touched each time a job uses it.
const USED: &str = "forgust-used";
/// How often the mirrors' sizes are added up, at most.
const EVICT_EVERY: Duration = Duration::from_secs(60);

pub(crate) struct Mirrors {
    dir: PathBuf,
    git: PathBuf,
    /// The server's URL and the authority of its certificate, when pinned.
    ca_file: Option<(String, PathBuf)>,
    max_bytes: u64,
    max_age: Duration,
    /// A mirror's locks, by its folder's name.
    locks: Mutex<HashMap<String, Arc<MirrorLock>>>,
    last_evict: Mutex<Option<Instant>>,
    /// What's kept, as of the last eviction; None before the first.
    usage: Mutex<Option<MirrorsUsage>>,
}

/// A mirror's locks: jobs read it at once (their seeds are made side by
/// side), and fetch into it one at a time; making it and removing it have
/// it alone.
#[derive(Default)]
struct MirrorLock {
    using: Arc<tokio::sync::RwLock<()>>,
    fetching: tokio::sync::Mutex<()>,
}

/// A repository made from a mirror for one job: its `.git`, in a folder
/// removed when dropped.
pub(crate) struct Seed {
    pub(crate) dir: tempfile::TempDir,
}

/// `git`, away from the host's config (its filters, its hooks).
pub(crate) fn git_command(git: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(git);
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        // not git 3's defaults (SHA-256, reftable): a seed is read by the
        // git of the job's image, which can be older
        .env("GIT_DEFAULT_HASH", "sha1")
        .env("GIT_DEFAULT_REF_FORMAT", "files")
        .env("LC_ALL", "C");
    cmd
}

/// To make an empty repository in the current folder, or `GIT_DIR`.
pub(crate) fn init_args(sha256: bool, bare: bool) -> Vec<&'static str> {
    let mut init = vec!["init", "--quiet", "--template="];
    init.extend(bare.then_some("--bare"));
    init.extend(sha256.then_some("--object-format=sha256"));
    init
}

/// Where a seed has the commit `sha`, for the agent's checkout.
pub(crate) fn seed_refspec(sha: &str) -> String {
    format!("+{sha}:refs/forgust/checkout")
}

impl Mirrors {
    /// None when they're off (`mirror_max_size_mb = 0`) or the host has no
    /// `git` (said once, here).
    pub(crate) fn new(cfg: &config::Config) -> Result<Option<Arc<Self>>> {
        if cfg.git.mirror_max_size_mb == 0 {
            return Ok(None);
        }
        let Some(git) = find_git() else {
            warn!("no `git` on this host: no git mirrors, jobs fetch their checkout themselves");
            return Ok(None);
        };
        let dir = cfg.cache.dir().join(".mirrors");
        let tmp = dir.join(".tmp");
        std::fs::create_dir_all(&tmp).with_context(|| format!("creating {}", dir.display()))?;
        // what a crash left, seeds being made and mirrors never made whole:
        // out of the way now (a job may make one of that name at once),
        // removed on a thread of its own
        let half_made = std::fs::read_dir(&dir)?.flatten().map(|e| e.path());
        for (n, p) in half_made.filter(|p| p.extension().is_some_and(|e| e == "git") && !p.join(USED).exists()).enumerate() {
            std::fs::rename(&p, tmp.join(format!("half-made-{n}"))).with_context(|| format!("moving {}", p.display()))?;
        }
        crate::remove_in_background(std::fs::read_dir(&tmp)?.flatten().map(|e| e.path()).collect());
        info!(git = %git.display(), dir = %dir.display(), "git mirrors");
        let mirrors = Arc::new(Self {
            dir,
            git,
            ca_file: match &cfg.ca_file {
                Some(f) => Some((format!("{}/", cfg.url.trim_end_matches('/')), std::path::absolute(f)?)),
                None => None,
            },
            max_bytes: cfg.git.mirror_max_size_mb.saturating_mul(1024 * 1024),
            max_age: Duration::from_secs(u64::from(cfg.git.mirror_max_age_days) * 86_400),
            locks: Default::default(),
            last_evict: Default::default(),
            usage: Default::default(),
        });
        // what aged while the runner was down, and the usage to report
        let this = mirrors.clone();
        std::thread::spawn(move || this.evict());
        Ok(Some(mirrors))
    }

    /// This host's mirrors, as of the last eviction; None until they were measured.
    pub(crate) fn usage(&self) -> Option<MirrorsUsage> {
        *self.usage.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_of(&self, name: &str) -> Arc<MirrorLock> {
        self.locks.lock().unwrap_or_else(|e| e.into_inner()).entry(name.to_owned()).or_default().clone()
    }

    /// The job's commit from the mirror of `c.url`, updated first: None when
    /// the mirror can't give it (why is in the log): the checkout then
    /// fetches it as before.
    pub(crate) async fn seed(self: &Arc<Self>, c: &Checkout, token: &str, log: &Log) -> Option<Seed> {
        let started = Instant::now();
        let (this, c, token) = (self.clone(), c.clone(), token.to_owned());
        // a task of its own: a job canceled meanwhile never kills a fetch
        // into the mirror halfway (its ref locks would stay)
        let made = tokio::spawn(async move {
            let made = this.make(&c, &token).await;
            this.evict_soon();
            made
        });
        match made.await {
            Ok(Ok(seed)) => {
                log.line(&format!("Updated the runner's mirror of the repository ({:.1} s)", started.elapsed().as_secs_f64()));
                Some(seed)
            }
            Ok(Err(e)) => {
                log.line(&format!("\x1b[33;1mThe runner's mirror of the repository can't be used: {e:#}\x1b[0m"));
                None
            }
            Err(e) => {
                warn!(error = %e, "making a seed");
                None
            }
        }
    }

    /// [`Mirrors::seed`]'s work: the mirror made if it isn't, updated, then
    /// the job's commit fetched from it.
    async fn make(&self, c: &Checkout, token: &str) -> Result<Seed> {
        let name = mirror_name(&c.url);
        let path = self.dir.join(&name);
        let lock = self.lock_of(&name);
        if !path.join(USED).exists() {
            let _alone = lock.using.write().await;
            if !path.join(USED).exists() {
                self.create(&path, &c.sha).await?;
            }
        }
        let _reading = lock.using.read().await;
        // removed while the job waited
        if !path.join(USED).exists() {
            bail!("it was removed meanwhile");
        }
        touch(&path.join(USED));
        {
            let _fetching = lock.fetching.lock().await;
            self.update(&path, c, token).await?;
        }
        Ok(Seed { dir: self.make_seed(&path, c).await? })
    }

    /// An empty mirror at `path`, for commits like `sha`.
    async fn create(&self, path: &Path, sha: &str) -> Result<()> {
        tokio::fs::create_dir_all(path).await?;
        self.init(path, sha, true).await?;
        // a seed's fetch asks for a commit no ref may name (the ref moved on)
        self.git(path, &["config", "uploadpack.allowAnySHA1InWant", "true"], None).await?;
        self.git(path, &["config", "core.logAllRefUpdates", "false"], None).await?;
        touch(&path.join(USED));
        Ok(())
    }

    /// An empty repository in `dir`, bare or not, of the object format of
    /// commit `sha` (the flag only for SHA-256, so an older git still makes
    /// SHA-1 ones: [`Mirrors::git`] says so to git 3).
    async fn init(&self, dir: &Path, sha: &str, bare: bool) -> Result<()> {
        self.git(dir, &init_args(sha.len() == 64, bare), None).await
    }

    /// What the mirror lacks of `c.git_ref`, at the checkout's depth (all of
    /// its history without one), then the commit itself when the ref no
    /// longer leads to it. Either fetch must go through with the job's
    /// token: a commit the mirror has already is no reason to skip it.
    async fn update(&self, path: &Path, c: &Checkout, token: &str) -> Result<()> {
        let auth = Auth { base: c.base.as_deref().unwrap_or(&c.url), token };
        let refspec = format!("+{}:{}", c.git_ref, mirror_ref(&c.git_ref));
        let depth = c.depth.map(|d| format!("--depth={d}"));
        let fetch = |what: &str| {
            let deepen = match &depth {
                Some(d) => Some(d.clone()),
                // a mirror an earlier job's depth left shallow
                None => path.join("shallow").exists().then(|| "--unshallow".to_owned()),
            };
            let mut args = vec!["fetch".to_owned(), "--no-tags".into(), "--quiet".into(), "--no-write-fetch-head".into()];
            args.extend(deepen);
            args.extend([c.url.clone(), what.to_owned()]);
            args
        };
        let by_ref = self.git(path, &refs(&fetch(&refspec)), Some(&auth)).await;
        if by_ref.is_err() {
            // the ref is gone, or the token was refused: a fetch of a commit
            // the mirror has never asks the forge, so it's asked now
            self.git(path, &["ls-remote", "--quiet", &c.url, "HEAD"], Some(&auth)).await.map_err(|e| by_ref.err().unwrap_or(e))?;
        }
        if self.has_commit(path, &c.sha).await {
            return Ok(());
        }
        // gone or moved on: the commit, which the pipeline keeps fetchable
        self.git(path, &refs(&fetch(&c.sha)), Some(&auth)).await?;
        if !self.has_commit(path, &c.sha).await {
            bail!("the fetch didn't bring {}", c.sha);
        }
        Ok(())
    }

    async fn has_commit(&self, path: &Path, sha: &str) -> bool {
        self.git(path, &["cat-file", "-e", &format!("{sha}^{{commit}}")], None).await.is_ok()
    }

    /// A repository of the job's commit at the checkout's depth, fetched
    /// from the mirror: the `.git` of a folder of `.tmp`.
    async fn make_seed(&self, mirror: &Path, c: &Checkout) -> Result<tempfile::TempDir> {
        let tmp = tempfile::Builder::new().prefix("seed-").tempdir_in(self.dir.join(".tmp"))?;
        self.init(tmp.path(), &c.sha, false).await?;
        let from = format!("file://{}", mirror.display());
        let refspec = seed_refspec(&c.sha);
        let depth = c.depth.map(|d| format!("--depth={d}"));
        let mut fetch = vec!["fetch", "--no-tags", "--quiet", "--no-write-fetch-head"];
        fetch.extend(depth.as_deref());
        fetch.extend([from.as_str(), refspec.as_str()]);
        self.git(tmp.path(), &fetch, None).await?;
        Ok(tmp)
    }

    /// `git args` in `dir`, away from the host's git config; the job token
    /// in the environment (not the arguments, which `ps` shows), for the
    /// forge's URLs only. Killed if the job goes.
    async fn git(&self, dir: &Path, args: &[&str], auth: Option<&Auth<'_>>) -> Result<()> {
        let mut cmd = tokio::process::Command::from(git_command(&self.git));
        cmd.args(args)
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        // a fetch that stalls gives up after a minute: the project's next
        // jobs wait for it, and fetch by themselves after
        let mut config = vec![
            ("http.lowSpeedLimit".to_owned(), "1".to_owned()),
            ("http.lowSpeedTime".to_owned(), "60".to_owned()),
            // `dir` can be a mirror, a bare repository: git 3 refuses one it finds by itself
            ("safe.bareRepository".to_owned(), "all".to_owned()),
        ];
        if let Some((base, ca)) = &self.ca_file {
            config.push((format!("http.{base}.sslCAInfo"), ca.display().to_string()));
        }
        if let Some(a) = auth {
            config.push((
                format!("http.{}.extraHeader", a.base),
                format!("Authorization: Basic {}", forgust_oci::basic("gitlab-ci-token", a.token)),
            ));
        }
        cmd.env("GIT_CONFIG_COUNT", config.len().to_string());
        for (i, (k, v)) in config.into_iter().enumerate() {
            cmd.env(format!("GIT_CONFIG_KEY_{i}"), k).env(format!("GIT_CONFIG_VALUE_{i}"), v);
        }
        let out = cmd.output().await.with_context(|| format!("running {}", self.git.display()))?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        let mut err = err.trim().lines().last().unwrap_or("").to_owned();
        if let Some(a) = auth {
            err = err.replace(a.token, "[MASKED]");
        }
        bail!("`git {}` failed: {err}", args.first().copied().unwrap_or(""))
    }

    /// Unless it ran a minute ago: the mirrors past their age, then the
    /// least recently used past the size, but those in use.
    fn evict_soon(self: &Arc<Self>) {
        {
            let mut last = self.last_evict.lock().unwrap_or_else(|e| e.into_inner());
            if last.is_some_and(|t| t.elapsed() < EVICT_EVERY) {
                return;
            }
            *last = Some(Instant::now());
        }
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.evict());
    }

    fn evict(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        // (last use, bytes, folder's name)
        let mut all: Vec<(SystemTime, u64, String)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                let used = std::fs::metadata(e.path().join(USED)).ok()?.modified().ok()?;
                name.ends_with(".git").then(|| (used, size_of(&e.path()), name))
            })
            .collect();
        all.sort_by_key(|m| std::cmp::Reverse(m.0));
        let now = SystemTime::now();
        let mut left = MirrorsUsage { max_bytes: self.max_bytes, ..MirrorsUsage::default() };
        for (used, bytes, name) in all {
            left.bytes += bytes;
            left.entries += 1;
            let old = now.duration_since(used).unwrap_or_default() > self.max_age;
            if !old && left.bytes <= self.max_bytes {
                continue;
            }
            let lock = self.lock_of(&name);
            let Ok(_alone) = lock.using.try_write() else { continue };
            debug!(mirror = %name, bytes, old, "removing a git mirror");
            if std::fs::remove_dir_all(self.dir.join(&name)).is_ok() {
                left.bytes -= bytes;
                left.entries -= 1;
            }
        }
        *self.usage.lock().unwrap_or_else(|e| e.into_inner()) = Some(left);
    }
}

impl Seed {
    /// Its `.git` moved to `to` (copied when that's on another file
    /// system): for an executor on this host. Blocking.
    pub(crate) fn move_into(self, to: &Path) -> std::io::Result<()> {
        let git = self.dir.path().join(".git");
        match std::fs::rename(&git, to) {
            Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => copy_tree(&git, to),
            r => r,
        }
    }

    /// Its `.git` as a tar of [`agent::SEED_DIR`], owned by root (the agent
    /// gives it to the steps' user), in pieces, from a blocking thread.
    pub(crate) fn send(&self, tx: mpsc::Sender<Bytes>) -> tokio::task::JoinHandle<std::io::Result<()>> {
        let git = self.dir.path().join(".git");
        tokio::task::spawn_blocking(move || {
            let mut b = tar::Builder::new(crate::transfer::ChunkWriter::new(tx));
            b.follow_symlinks(false);
            b.mode(tar::HeaderMode::Deterministic);
            b.append_dir_all(agent::SEED_DIR, git)?;
            std::io::Write::flush(&mut b.into_inner()?)
        })
    }
}

/// `from` copied to `to`: folders, files and links (as links).
pub(crate) fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
    } else if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
    } else {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

fn refs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

struct Auth<'a> {
    base: &'a str,
    token: &'a str,
}

/// A mirror's folder: of its URL (a project renamed gets a new one, and
/// the old one ages out).
fn mirror_name(url: &str) -> String {
    use sha2::Digest as _;
    format!("{}.git", hex::encode(&sha2::Sha256::digest(url.trim_end_matches('/').as_bytes())[..12]))
}

/// Where the mirror keeps a ref it fetched: `refs/heads/main` →
/// `refs/mirror/heads/main`.
fn mirror_ref(git_ref: &str) -> String {
    format!("refs/mirror/{}", git_ref.strip_prefix("refs/").unwrap_or(git_ref))
}

fn touch(path: &Path) {
    let f = std::fs::File::options().create(true).truncate(false).write(true).open(path);
    if let Ok(f) = f {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// The bytes of the files under `path`.
fn size_of(path: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(path) else { return 0 };
    if !m.is_dir() {
        return m.len();
    }
    std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| size_of(&e.path())).sum()
}

/// `git` on the `PATH`.
fn find_git() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join("git")).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use forgust_runner_protocol::job::JobId;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_DEFAULT_HASH", "sha1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn commit(repo: &Path, n: u32) -> String {
        std::fs::write(repo.join("f"), n.to_string()).unwrap();
        git(repo, &["add", "f"]);
        git(repo, &["commit", "-q", "-m", &n.to_string()]);
        git(repo, &["rev-parse", "HEAD"])
    }

    /// Each job gets its commit at its depth, the first one too, new commits
    /// fetched on the way; a commit its branch no longer leads to; a full
    /// history after shallow ones. A job whose fetch fails gets nothing,
    /// even when the mirror has its commit.
    #[tokio::test]
    async fn the_mirror_seeds_the_jobs_after_the_first() {
        if find_git().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let origin = dir.path().join("origin");
        std::fs::create_dir(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        let first = commit(&origin, 1);
        let cfg = config::Config {
            url: "http://127.0.0.1:1".into(),
            ca_file: None,
            runner_id: 1,
            key_file: "k".into(),
            name: "r".into(),
            docker: config::Docker::default(),
            shell: config::Shell::default(),
            cache: config::Cache { dir: Some(dir.path().join("cache")), ..config::Cache::default() },
            git: config::Git::default(),
            node_dir: None,
            microvm: Default::default(),
        };
        let mirrors = Mirrors::new(&cfg).unwrap().unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let log = Log::new(JobId(1), tx);
        let checkout = |sha: &str, depth| Checkout {
            url: format!("file://{}", origin.display()),
            sha: sha.to_owned(),
            git_ref: "refs/heads/main".into(),
            depth,
            lfs: false,
            base: None,
            submodules: None,
        };
        let seed = mirrors.seed(&checkout(&first, Some(1)), "job-token", &log).await.expect("the first job too");
        assert_eq!(git(seed.dir.path(), &["rev-parse", "refs/forgust/checkout"]), first);

        let second = commit(&origin, 2);
        let third = commit(&origin, 3);
        let seed = mirrors.seed(&checkout(&third, Some(2)), "job-token", &log).await.expect("seeded");
        let repo = seed.dir.path();
        assert_eq!(git(repo, &["rev-parse", "refs/forgust/checkout"]), third);
        assert_eq!(git(repo, &["rev-list", "--count", "refs/forgust/checkout"]), "2", "at its depth");
        assert!(git(repo, &["remote"]).is_empty(), "the agent adds its own");

        // the branch moved on and the job's commit is no longer on it
        git(&origin, &["reset", "-q", "--hard", &first]);
        commit(&origin, 4);
        let seed = mirrors.seed(&checkout(&second, None), "job-token", &log).await.expect("seeded");
        assert_eq!(git(seed.dir.path(), &["rev-list", "--count", "refs/forgust/checkout"]), "2", "its whole history");

        // what goes into the job: the repository under the seed's name, root's
        let (tx, mut rx) = mpsc::channel(64);
        let sending = seed.send(tx);
        let mut tar = Vec::new();
        while let Some(b) = rx.recv().await {
            tar.extend_from_slice(&b);
        }
        sending.await.unwrap().unwrap();
        let mut archive = tar::Archive::new(tar.as_slice());
        let entries: Vec<(String, u64)> = archive
            .entries()
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.path().unwrap().display().to_string(), e.header().uid().unwrap()))
            .collect();
        assert!(entries.iter().any(|(p, _)| p == &format!("{}/HEAD", agent::SEED_DIR)), "{entries:?}");
        assert!(entries.iter().all(|(p, uid)| p.starts_with(agent::SEED_DIR) && *uid == 0));

        // the repository can't be fetched (as with a token it refuses): no
        // seed, though the mirror has the commit
        std::fs::rename(&origin, dir.path().join("gone")).unwrap();
        assert!(mirrors.seed(&checkout(&third, None), "job-token", &log).await.is_none());
    }

    #[test]
    fn mirrors_are_named_by_their_url() {
        assert_eq!(mirror_name("https://f.example/a/b.git"), mirror_name("https://f.example/a/b.git/"));
        assert_ne!(mirror_name("https://f.example/a/b.git"), mirror_name("https://f.example/a/c.git"));
        assert!(mirror_name("x").ends_with(".git"));
        assert_eq!(mirror_ref("refs/heads/main"), "refs/mirror/heads/main");
        assert_eq!(mirror_ref("refs/merge-requests/4/head"), "refs/mirror/merge-requests/4/head");
    }
}
