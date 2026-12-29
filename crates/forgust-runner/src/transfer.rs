//! The runner's side of transfer steps: storage and the network. The step
//! agent packs and unpacks the workspace's files as tars; here they become
//! what's kept, and back.
//!
//! - Artifacts: a zip (fast deflate; files already compressed are stored),
//!   and each report gzipped, sent to the server
//!   ([`forgust_runner_protocol::transfer`]); a needed job's zip comes back
//!   as a tar.
//! - Caches: tar.zst on every core, kept on this host and, when shared, on
//!   the server too. A restore tries this host first.
//! - Actions (git): pinned by the server, downloaded from it as a tar.zst
//!   ([`crate::functions`] keeps them).
//!
//! The caches of this host, its functions and its actions share
//! `[cache] max_size_mb` and `max_age_days`.
//!
//! A cache is a speed-up: what goes wrong with one is a warning. What goes
//! wrong with artifacts fails the step.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use forgust_runner_protocol::job::{Artifacts, Cache, JobId, Step, StepKind};
use forgust_runner_protocol::message::{
    CachePart, CacheParts, CacheUsage, MAX_CACHE_PROJECTS, ProjectCaches, TransferKind, TransferOutcome, TransferReport,
};
use forgust_runner_protocol::paths::Selection;
use forgust_runner_protocol::transfer::{
    CACHE_KEY_HEADER, CACHE_LOCAL_HEADER, JOB_TOKEN_HEADER, MAX_FALLBACK_KEYS, ResolveAction, ResolvedAction, UploadRequest, UploadTicket,
    cache_key_falls_back, cache_key_scope, unscoped_cache_key,
};
use futures::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, watch};

use crate::config;
use crate::executor::Log;

/// Pieces of a tar going to the agent.
pub const CHUNK: usize = 256 * 1024;
/// Tries of an upload's bytes.
const PUT_TRIES: u32 = 3;
/// Kept as they are in a zip: compressing them again gains nothing.
const COMPRESSED: &[&str] = &[
    "zip", "gz", "tgz", "xz", "txz", "zst", "bz2", "7z", "rar", "jar", "war", "whl", "apk", "deb", "rpm", "png", "jpg", "jpeg", "gif",
    "webp", "avif", "mp3", "mp4", "webm", "woff", "woff2", "br",
];

/// A file this big is compressed in a zip only if samples of it shrink:
/// deflating what doesn't is slow (about 80 MB/s) and makes it larger.
const SAMPLED_FROM: u64 = 1 << 20;
/// Its samples: how many, spread over the file, and how long.
const SAMPLES: u64 = 8;
const SAMPLE: usize = 16 * 1024;

/// The job a transfer belongs to.
#[derive(Clone)]
pub struct JobRef {
    pub id: JobId,
    pub project_id: i64,
    pub token: String,
}

pub struct Transfers {
    /// To the server.
    server: reqwest::Client,
    /// To the object store (presigned URLs).
    http: reqwest::Client,
    base: reqwest::Url,
    cache: Arc<LocalCache>,
    shared: bool,
    tmp: PathBuf,
    /// Uploads of shared caches still going after their job's result, by job.
    late: std::sync::Mutex<std::collections::HashMap<JobId, Vec<tokio::task::JoinHandle<()>>>>,
    /// The caches being saved on this host: the last saved stays, and a job
    /// that restores one meanwhile waits for it.
    saving: Turns,
    /// The caches going up to the server, which keeps the last that came.
    sending: Turns,
}

/// Caches that several jobs may write at once: they take turns.
#[derive(Default)]
struct Turns(std::sync::Mutex<std::collections::HashMap<(i64, String), Over>>);

/// Tells that a turn is over: its [`Turn`] is gone.
type Over = watch::Receiver<()>;

/// A job's turn to write a cache, until dropped.
pub(crate) struct Turn {
    _over: watch::Sender<()>,
    /// The turn before it, on the same cache.
    before: Option<Over>,
}

impl Turns {
    /// A turn on the cache `key` of `project`, after those taken already.
    fn take(&self, project: i64, key: &str) -> Turn {
        self.take_all(project, std::iter::once(key.to_owned())).remove(0)
    }

    /// A turn on each of `keys` at once, so that two jobs which write
    /// several never wait for each other.
    fn take_all(&self, project: i64, keys: impl Iterator<Item = String>) -> Vec<Turn> {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        last.retain(|_, turn| turn.has_changed().is_ok());
        keys.map(|key| {
            let (tx, rx) = watch::channel(());
            Turn { _over: tx, before: last.insert((project, key), rx) }
        })
        .collect()
    }

    /// The caches of `project` being written whose key `wants` accepts.
    fn on(&self, project: i64, wants: impl Fn(&str) -> bool) -> Vec<(String, Over)> {
        let last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let on = last.iter().filter(|((p, key), turn)| *p == project && wants(key) && turn.has_changed().is_ok());
        on.map(|((_, key), turn)| (key.clone(), turn.clone())).collect()
    }
}

impl Turn {
    /// Wait until the turn before it is over.
    async fn come(&self) {
        if let Some(before) = &self.before {
            over(before.clone()).await;
        }
    }
}

async fn over(mut turn: Over) {
    // nothing is ever sent: it ends with its sender
    while turn.changed().await.is_ok() {}
}

impl Transfers {
    pub fn new(cfg: &config::Config) -> Result<Self> {
        let dir = cfg.cache.dir();
        let tmp = dir.join(".tmp");
        // what a crash left half-written
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        let server = crate::tls::server_client(cfg)?.build()?;
        let http = reqwest::Client::builder()
            // a presigned redirect is followed without the job token
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(format!("forgust-runner/{}", crate::VERSION))
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        let base = reqwest::Url::parse(cfg.url.trim_end_matches('/')).with_context(|| format!("the server's url `{}`", cfg.url))?;
        let cache =
            Arc::new(LocalCache::new(dir, cfg.cache.max_size_mb << 20, Duration::from_secs(u64::from(cfg.cache.max_age_days) * 86400)));
        // what aged while the runner was down, and the usage to report
        cache.evict(None);
        Ok(Self {
            server,
            http,
            base,
            cache,
            shared: cfg.cache.shared,
            tmp,
            late: Default::default(),
            sending: Default::default(),
            saving: Default::default(),
        })
    }

    /// [`LocalCache::evict`], off the async threads: it lists every cache.
    pub(crate) async fn evict(&self, keep: Option<PathBuf>) {
        let cache = self.cache.clone();
        let _ = tokio::task::spawn_blocking(move || cache.evict(keep.as_deref())).await;
    }

    /// How many actions' folders evictions removed so far: what was built
    /// of them may go too.
    pub(crate) fn actions_removed(&self) -> u64 {
        self.cache.actions_removed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// This host's caches, as of the last eviction.
    pub fn usage(&self) -> CacheUsage {
        self.cache.usage.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// A file to spool into, removed when dropped.
    fn spool(&self) -> io::Result<tempfile::TempPath> {
        Ok(tempfile::Builder::new().prefix("spool-").tempfile_in(&self.tmp)?.into_temp_path())
    }

    /// Where the tar of an outgoing step goes as the agent sends it: written
    /// on a blocking thread, and a cache compressed on the way.
    pub fn outgoing(&self, step: &Step) -> io::Result<Outgoing> {
        let path = self.spool()?;
        let compress = matches!(step.kind, StepKind::SaveCache(_));
        let (tx, rx) = mpsc::channel(4);
        let dst = path.to_path_buf();
        let writer = tokio::task::spawn_blocking(move || write_spool(rx, &dst, compress));
        Ok(Outgoing { tx, writer, path, started: Instant::now() })
    }

    // ------------------------------------------------------------ out of the workspace

    /// Keep what the agent packed for an outgoing step (`files` of `bytes`):
    /// whether the step succeeded. What it kept is reported to the server.
    /// `turn`: the one a cache already has ([`Self::saving`]), if any.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn save(
        self: &Arc<Self>,
        job: &JobRef,
        step: &Step,
        out: Outgoing,
        turn: Option<Turn>,
        files: u64,
        bytes: u64,
        log: &Log,
    ) -> bool {
        let spooled = match out.finish().await {
            Ok(s) => s,
            Err(e) => {
                log.line(&format!("\x1b[31;1mThe step's files were not kept: {e:#}\x1b[0m"));
                report(step, Moved::failed(), log);
                // only artifacts fail the job
                return !matches!(step.kind, StepKind::UploadArtifacts(_));
            }
        };
        let (ok, moved) = match &step.kind {
            StepKind::SaveCache(c) => {
                let turn = turn.unwrap_or_else(|| self.saving.take(job.project_id, &c.key));
                turn.come().await;
                match self.save_cache(job, c, spooled, files, bytes, log).await {
                    Ok(m) => (true, m),
                    Err(e) => {
                        log.line(&format!("\x1b[33;1mCache {} not saved: {e:#}\x1b[0m", c.key));
                        (true, Moved::failed())
                    }
                }
            }
            StepKind::UploadArtifacts(a) => match self.upload_artifacts(job, a, spooled.path, log).await {
                Ok(m) => (true, m),
                Err(e) => {
                    log.line(&format!("\x1b[31;1mArtifacts not uploaded: {e:#}\x1b[0m"));
                    (false, Moved::failed())
                }
            },
            _ => return false,
        };
        report(step, moved, log);
        ok
    }

    /// The turns to save the caches `keys` of `project`, one after the
    /// other: to take before the result of their job goes out, so that a job
    /// that follows waits for them.
    pub(crate) fn saving(&self, project: i64, keys: impl Iterator<Item = String>) -> Vec<Turn> {
        self.saving.take_all(project, keys)
    }

    /// Wait for the saves of `project`'s caches whose key `wants` accepts.
    async fn saved(&self, project: i64, wants: impl Fn(&str) -> bool, log: &Log) {
        for (key, save) in self.saving.on(project, wants) {
            log.line(&format!("Waiting for cache {key}, which an earlier job still saves"));
            over(save).await;
        }
    }

    /// `out`: the tar.zst, compressed as it came.
    async fn save_cache(self: &Arc<Self>, job: &JobRef, c: &Cache, out: Spooled, files: u64, bytes: u64, log: &Log) -> Result<Moved> {
        if files == 0 {
            log.line(&format!("No files matched {}: cache {} not saved", c.files.paths.join(", "), c.key));
            return Ok(Moved { outcome: TransferOutcome::Empty, bytes: 0, files: 0 });
        }
        let (size, sha256) = (out.size, out.sha256);
        let kept = self.cache.put(job.project_id, &c.key, out.path, &sha256)?;
        log.line(&format!(
            "Saved cache {}: {}, {} → {} ({})",
            c.key,
            count_files(files),
            human(bytes),
            human(size),
            secs(out.started.elapsed())
        ));
        self.evict(Some(kept.clone())).await;
        self.share(job, c, kept, log).await?;
        Ok(Moved { outcome: TransferOutcome::Done, bytes: size, files })
    }

    /// The cache of the save step `step` is as this host keeps it: the server
    /// gets this host's copy if it should have it and hasn't (it was kept
    /// here only, its upload failed, or the server dropped it).
    pub async fn unchanged(self: &Arc<Self>, job: &JobRef, step: &Step, log: &Log) {
        let StepKind::SaveCache(c) = &step.kind else { return };
        if !self.shared {
            return;
        }
        let Some(kept) = self.cache.hit(job.project_id, &c.key) else { return };
        if let Err(e) = self.share(job, c, kept, log).await {
            log.line(&format!("\x1b[33;1mCache {} not shared: {e:#}\x1b[0m", c.key));
        }
    }

    /// Send the server the cache `c`, `kept` on this host, when caches are
    /// shared and the server wants it. The job doesn't wait for the bytes:
    /// they go up after its result, its slot free for another job meanwhile.
    async fn share(self: &Arc<Self>, job: &JobRef, c: &Cache, kept: PathBuf, log: &Log) -> Result<()> {
        if !self.shared {
            return Ok(());
        }
        let turn = self.sending.take(job.project_id, &c.key);
        // the same key still goes up for another job: only then is it known
        // what the server has
        let started = match &turn.before {
            Some(_) => None,
            None => match self.start_sharing(job, &c.key, &kept).await? {
                Started::Skipped => {
                    log.line(&format!("The server already has this cache {}", c.key));
                    return Ok(());
                }
                Started::Local => {
                    log.line(&format!("Kept cache {} on this host: no other runner takes this project's jobs", c.key));
                    return Ok(());
                }
                Started::Ticket(ticket) => Some(ticket),
            },
        };
        log.line(&format!("Sharing cache {} through the server, after the job", c.key));
        let (me, job_ref, key) = (self.clone(), job.clone(), c.key.clone());
        let upload = tokio::spawn(async move {
            turn.come().await;
            let at = Instant::now();
            let sent = async {
                let ticket = match started {
                    Some(t) => t,
                    None => match me.start_sharing(&job_ref, &key, &kept).await? {
                        Started::Ticket(t) => t,
                        Started::Skipped | Started::Local => return Ok(()),
                    },
                };
                send_upload(&me, &job_ref, &ticket, &kept).await
            };
            match sent.await {
                Ok(()) => tracing::info!(job = %job_ref.id, cache = %key, "shared through the server in {}", secs(at.elapsed())),
                Err(e) => {
                    tracing::warn!(job = %job_ref.id, cache = %key, error = %format!("{e:#}"), "cache not shared through the server")
                }
            }
            drop(turn);
        });
        self.late.lock().unwrap_or_else(|e| e.into_inner()).entry(job.id).or_default().push(upload);
        Ok(())
    }

    /// Ask the server to take the cache `key` as `kept` holds it now.
    async fn start_sharing(&self, job: &JobRef, key: &str, kept: &Path) -> Result<Started> {
        let (cache, path) = (self.cache.clone(), kept.to_owned());
        let (size, sha256) = tokio::task::spawn_blocking(move || cache.sum(&path)).await??;
        self.start_upload(job, &UploadRequest::Cache { key: key.to_owned(), size, sha256 }).await
    }

    /// Wait for the uploads of `job`'s shared caches that outlive its result.
    pub async fn late_uploads(&self, job: JobId) {
        let uploads = self.late.lock().unwrap_or_else(|e| e.into_inner()).remove(&job).unwrap_or_default();
        futures::future::join_all(uploads).await;
    }

    async fn upload_artifacts(&self, job: &JobRef, a: &Artifacts, tar: tempfile::TempPath, log: &Log) -> Result<Moved> {
        let started = Instant::now();
        let outputs = {
            let (src, a, tmp) = (tar.to_path_buf(), a.clone(), self.tmp.clone());
            tokio::task::spawn_blocking(move || split_artifacts(&src, &a, &tmp)).await??
        };
        drop(tar);
        if let Some(p) = &a.archive
            && !outputs.iter().any(|o| o.file_type == "archive")
        {
            log.line(&format!("\x1b[33;1mNo files matched {}: no archive kept\x1b[0m", p.paths.join(", ")));
        }
        for r in &a.reports {
            if !outputs.iter().any(|o| o.file_type == r.file_type) {
                log.line(&format!("\x1b[33;1mNo {} report: no file matched {}\x1b[0m", r.file_type, r.paths.join(", ")));
            }
        }
        let mut moved =
            Moved { outcome: if outputs.is_empty() { TransferOutcome::Empty } else { TransferOutcome::Done }, bytes: 0, files: 0 };
        for o in outputs {
            let size = std::fs::metadata(&o.path)?.len();
            moved.bytes += size;
            moved.files += o.files;
            let req = UploadRequest::Artifact {
                file_type: o.file_type.clone(),
                file_format: o.file_format.into(),
                filename: o.filename.into(),
                size,
                expire_in: a.expire_in.clone(),
            };
            async {
                if let Started::Ticket(t) = self.start_upload(job, &req).await? {
                    send_upload(self, job, &t, &o.path).await?;
                }
                anyhow::Ok(())
            }
            .await
            .with_context(|| format!("the {}", if o.file_type == "archive" { "archive" } else { &o.file_type }))?;
            let what =
                if o.file_type == "archive" { "Uploaded artifacts".to_string() } else { format!("Uploaded the {} report", o.file_type) };
            log.line(&format!("{what}: {}, {}", count_files(o.files), human(size)));
        }
        log.line(&format!("Artifacts done in {}", secs(started.elapsed())));
        Ok(moved)
    }

    // ------------------------------------------------------------ into the workspace

    /// Send the agent the tar of an incoming step, in chunks: whether the
    /// step succeeded. A missing cache is not a failure. What came is
    /// reported to the server.
    ///
    /// For a cache, also the key it restored, without its scope: its own,
    /// or the fallback's that matched; None when nothing came.
    pub async fn restore(&self, job: &JobRef, step: &Step, tx: mpsc::Sender<Bytes>, log: &Log) -> (bool, Option<String>) {
        let (ok, moved, matched) = match &step.kind {
            StepKind::RestoreCache(c) => match self.restore_cache(job, c, tx, log).await {
                Ok((m, key)) => (true, m, key.map(|k| unscoped_cache_key(&k).to_owned())),
                Err(e) => {
                    log.line(&format!("\x1b[33;1mCache {} not restored: {e:#}\x1b[0m", c.key));
                    (true, Moved::failed(), None)
                }
            },
            StepKind::DownloadArtifacts { from } => {
                let ids: Vec<(i64, String)> = from.iter().map(|f| (f.id, f.name.clone())).collect();
                match self.download_artifacts(job, &ids, tx, log).await {
                    Ok(m) => (true, m, None),
                    Err(e) => {
                        log.line(&format!("\x1b[31;1mArtifacts not downloaded: {e:#}\x1b[0m"));
                        (false, Moved::failed(), None)
                    }
                }
            }
            _ => return (false, None),
        };
        report(step, moved, log);
        (ok, matched)
    }

    /// A cache from, in turn: this host's copy of its key, the server's (the
    /// key or a fallback), this host's newest of a fallback. The key that
    /// came (scoped), or None for a miss.
    async fn restore_cache(&self, job: &JobRef, c: &Cache, tx: mpsc::Sender<Bytes>, log: &Log) -> Result<(Moved, Option<String>)> {
        let started = Instant::now();
        let Some((key, path, from, outcome)) = self.find_cache(job, c, log).await? else {
            let place = if self.shared { "" } else { " on this host" };
            log.line(&format!("No cache {}{place} yet", c.key));
            return Ok((Moved { outcome: TransferOutcome::Miss, bytes: 0, files: 0 }, None));
        };
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        tokio::task::spawn_blocking(move || -> io::Result<()> {
            let mut d = zstd::Decoder::new(std::fs::File::open(&path)?)?;
            copy_chunks(&mut d, &tx)
        })
        .await??;
        let what = if key == c.key { String::new() } else { format!(" (its fallback {})", unscoped_cache_key(&key)) };
        log.line(&format!("Restored cache {}{what} from {from}: {} ({})", c.key, human(size), secs(started.elapsed())));
        Ok((Moved { outcome, bytes: size, files: 0 }, Some(key)))
    }

    /// Where the cache `c` restores from: (the key that matched, its file,
    /// where it came from, the outcome); None: nowhere has it.
    async fn find_cache(&self, job: &JobRef, c: &Cache, log: &Log) -> Result<Option<(String, PathBuf, &'static str, TransferOutcome)>> {
        self.saved(job.project_id, |key| key == c.key, log).await;
        if let Some(p) = self.cache.hit(job.project_id, &c.key) {
            return Ok(Some((c.key.clone(), p, "this host", TransferOutcome::HitHost)));
        }
        let scope = cache_key_scope(&c.key);
        if self.shared {
            let mut rest = format!("caches/{}", encode(&c.key));
            for (i, f) in c.fallback_keys.iter().take(MAX_FALLBACK_KEYS).enumerate() {
                rest.push(if i == 0 { '?' } else { '&' });
                rest.push_str("fallback=");
                rest.push_str(&encode(f));
            }
            if let Some(got) = self.fetch(job, rest, None).await? {
                if let Some(want) = &got.sha256
                    && !want.eq_ignore_ascii_case(&got.computed)
                {
                    bail!("the server's copy is damaged (sha256 {} instead of {want})", got.computed);
                }
                // the server names a key of this scope; any other is the step's own
                let key = got.key.filter(|k| scope.is_some() && cache_key_scope(k) == scope).unwrap_or_else(|| c.key.clone());
                let kept = self.cache.put(job.project_id, &key, got.path, &got.computed)?;
                self.evict(Some(kept.clone())).await;
                return Ok(Some((key, kept, "the server", TransferOutcome::HitShared)));
            }
        }
        let (Some(scope), false) = (scope, c.fallback_keys.is_empty()) else { return Ok(None) };
        self.saved(job.project_id, |key| c.fallback_keys.iter().any(|p| cache_key_falls_back(key, p, scope)), log).await;
        let (cache, project, prefixes) = (self.cache.clone(), job.project_id, c.fallback_keys.clone());
        let scope = scope.to_owned();
        let found = tokio::task::spawn_blocking(move || cache.fallback(project, &prefixes, &scope)).await?;
        Ok(found.map(|(key, p)| (key, p, "this host", TransferOutcome::HitHost)))
    }

    async fn download_artifacts(&self, job: &JobRef, from: &[(i64, String)], tx: mpsc::Sender<Bytes>, log: &Log) -> Result<Moved> {
        let started = Instant::now();
        // all at once, then unpacked in order
        let got = futures::future::join_all(from.iter().map(|(id, _)| self.fetch(job, format!("artifacts/{id}"), None))).await;
        let mut zips = Vec::new();
        let mut bytes = 0;
        for ((_, name), g) in from.iter().zip(got) {
            match g.with_context(|| format!("from {name}"))? {
                Some(f) => {
                    bytes += std::fs::metadata(&f.path).map_or(0, |m| m.len());
                    zips.push((name.clone(), f.path));
                }
                None => log.line(&format!("{name} kept no artifacts")),
            }
        }
        let names: Vec<String> = zips.iter().map(|(n, _)| n.clone()).collect();
        let files = tokio::task::spawn_blocking(move || zips_to_tar(&zips, tx)).await??;
        if !names.is_empty() {
            log.line(&format!("Downloaded the artifacts of {}: {} ({})", names.join(", "), count_files(files), secs(started.elapsed())));
        }
        let outcome = if names.is_empty() { TransferOutcome::Empty } else { TransferOutcome::Done };
        Ok(Moved { outcome, bytes, files })
    }

    // ------------------------------------------------------------ HTTP

    fn url(&self, job: &JobRef, rest: &str) -> Result<reqwest::Url> {
        job_url(&self.base, job, rest)
    }

    /// Ask the server for an upload: where to send it, or why not.
    async fn start_upload(&self, job: &JobRef, req: &UploadRequest) -> Result<Started> {
        let r = self.server.post(self.url(job, "uploads")?).header(JOB_TOKEN_HEADER, &job.token).json(req).send().await?;
        match r.status() {
            reqwest::StatusCode::NO_CONTENT if r.headers().contains_key(CACHE_LOCAL_HEADER) => Ok(Started::Local),
            reqwest::StatusCode::NO_CONTENT => Ok(Started::Skipped),
            s if s.is_success() => Ok(Started::Ticket(r.json().await?)),
            s => bail!("the server refused it ({s}): {}", r.text().await.unwrap_or_default().trim()),
        }
    }

    // ------------------------------------------------------------ actions

    /// Pin `reference` (an action a composite action uses) for the job: the
    /// commit, or why the server refused (its words).
    pub async fn resolve_action(&self, job: &JobRef, reference: &str) -> Result<String> {
        let body = ResolveAction { reference: reference.to_owned() };
        let r = self.server.post(self.url(job, "actions")?).header(JOB_TOKEN_HEADER, &job.token).json(&body).send().await?;
        if !r.status().is_success() {
            let why = r.text().await.unwrap_or_default();
            bail!("{}", why.trim());
        }
        let got: ResolvedAction = r.json().await?;
        Ok(got.sha)
    }

    /// The tar.zst of the job's action at commit `sha`, spooled.
    pub async fn download_action(&self, job: &JobRef, sha: &str) -> Result<tempfile::TempPath> {
        let got = self.fetch(job, format!("actions/{sha}"), Some(crate::functions::MAX_DOWNLOAD)).await?;
        Ok(got.context("the server has no such action")?.path)
    }

    /// GET `rest` of the job into a spooled file, of at most `limit` bytes;
    /// None when the server has nothing there (204).
    async fn fetch(&self, job: &JobRef, rest: String, limit: Option<u64>) -> Result<Option<Fetched>> {
        let r = self.server.get(self.url(job, &rest)?).header(JOB_TOKEN_HEADER, &job.token).send().await?;
        let sha256 = r.headers().get("X-Cache-Sha256").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let key = r.headers().get(CACHE_KEY_HEADER).and_then(|v| v.to_str().ok()).map(str::to_owned);
        let r = match r.status() {
            reqwest::StatusCode::NO_CONTENT => return Ok(None),
            s if s.is_redirection() => {
                let to = r.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).context("a redirect to nowhere")?;
                // presigned: no token
                self.http.get(to).send().await?
            }
            _ => r,
        };
        if !r.status().is_success() {
            bail!("the server answered {}: {}", r.status(), r.text().await.unwrap_or_default().trim());
        }
        let path = self.spool()?;
        let mut file = tokio::fs::File::create(&path).await?;
        let mut hash = Sha256::new();
        let mut body = r.bytes_stream();
        let mut n = 0u64;
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            n += chunk.len() as u64;
            if let Some(max) = limit
                && n > max
            {
                bail!("larger than {}", human(max));
            }
            hash.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(Some(Fetched { path, sha256, key, computed: hex::encode(hash.finalize()) }))
    }
}

/// What a transfer moved, for its report.
struct Moved {
    outcome: TransferOutcome,
    bytes: u64,
    files: u64,
}

impl Moved {
    fn failed() -> Self {
        Self { outcome: TransferOutcome::Failed, bytes: 0, files: 0 }
    }
}

fn report(step: &Step, m: Moved, log: &Log) {
    let Some(kind) = TransferKind::of(&step.kind) else { return };
    let key = match &step.kind {
        StepKind::RestoreCache(c) | StepKind::SaveCache(c) => Some(c.key.clone()),
        _ => None,
    };
    log.transfer(TransferReport { step: step.id.clone(), kind, key, outcome: m.outcome, bytes: m.bytes, files: m.files });
}

/// Send `file` for the upload `ticket`, then tell the server it is whole.
async fn send_upload(t: &Transfers, job: &JobRef, ticket: &UploadTicket, file: &Path) -> Result<()> {
    let size = std::fs::metadata(file)?.len();
    let mut tries = 0;
    loop {
        tries += 1;
        let body = tokio::fs::File::open(file).await?;
        let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::with_capacity(body, CHUNK));
        let put = if ticket.presigned {
            t.http.put(&ticket.url)
        } else {
            t.server.put(t.base.join(&ticket.url)?).header(JOB_TOKEN_HEADER, &job.token)
        };
        let sent = put.header(reqwest::header::CONTENT_LENGTH, size).body(body).send().await;
        match sent {
            Ok(r) if r.status().is_success() => break,
            Ok(r) if r.status().is_client_error() => {
                bail!("sending it was refused ({}): {}", r.status(), r.text().await.unwrap_or_default().trim())
            }
            Ok(r) if tries >= PUT_TRIES => bail!("sending it failed ({})", r.status()),
            Err(e) if tries >= PUT_TRIES => return Err(anyhow::Error::from(e).context("sending it failed")),
            _ => tokio::time::sleep(Duration::from_secs(u64::from(tries))).await,
        }
    }
    let r =
        t.server.post(job_url(&t.base, job, &format!("uploads/{}/done", ticket.id))?).header(JOB_TOKEN_HEADER, &job.token).send().await?;
    if !r.status().is_success() {
        bail!("the server didn't keep it ({}): {}", r.status(), r.text().await.unwrap_or_default().trim());
    }
    Ok(())
}

/// `rest` under the runner API of `job`.
fn job_url(base: &reqwest::Url, job: &JobRef, rest: &str) -> Result<reqwest::Url> {
    Ok(base.join(&format!("/api/runner/v1/jobs/{}/{rest}", job.id))?)
}

enum Started {
    /// Send it there.
    Ticket(UploadTicket),
    /// The server had exactly this cache already.
    Skipped,
    /// No other runner could use it: kept on this host only.
    Local,
}

struct Fetched {
    path: tempfile::TempPath,
    /// What the server says it is (caches).
    sha256: Option<String>,
    /// The key of the cache it sent (a fallback's, or the one asked for).
    key: Option<String>,
    computed: String,
}

/// `/` would split the path; keys have none, but a key is never trusted.
fn encode(key: &str) -> String {
    key.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// [`encode`] undone; None for a name it can't have made.
fn decode(name: &str) -> Option<String> {
    let b = name.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

// ---------------------------------------------------------------- formats

/// An outgoing step's tar, on its way to a spool file.
pub struct Outgoing {
    tx: mpsc::Sender<Bytes>,
    writer: tokio::task::JoinHandle<io::Result<(u64, String)>>,
    path: tempfile::TempPath,
    started: Instant,
}

impl Outgoing {
    /// The next piece. Dropped when the writer gave up: its error comes with `finish`.
    pub async fn write(&self, chunk: Bytes) {
        let _ = self.tx.send(chunk).await;
    }

    /// Where the pieces go, for a blocking reader ([`copy_chunks`]).
    pub(crate) fn sender(&self) -> mpsc::Sender<Bytes> {
        self.tx.clone()
    }

    /// The tar is whole: the file, once written.
    async fn finish(self) -> Result<Spooled> {
        drop(self.tx);
        let (size, sha256) = self.writer.await??;
        Ok(Spooled { path: self.path, size, sha256, started: self.started })
    }
}

/// What an outgoing step's tar became: a tar, or a cache's tar.zst.
struct Spooled {
    path: tempfile::TempPath,
    size: u64,
    /// Hex.
    sha256: String,
    started: Instant,
}

/// zstd workers of one archive. Each holds about 20 MB of buffers at level 3 and
/// every slot may compress at once, so one per core cost 280 MB for a 200 MiB
/// cache on 12 cores (`bench/runners.sh`); four already outrun a disk or a network.
const ZSTD_WORKERS: usize = 4;

/// Write what comes on `rx` to `dst`, as tar.zst on up to [`ZSTD_WORKERS`] cores
/// when `compress`: its size and sha256. Blocking.
fn write_spool(mut rx: mpsc::Receiver<Bytes>, dst: &Path, compress: bool) -> io::Result<(u64, String)> {
    struct Hashing<W> {
        inner: W,
        hash: Sha256,
        n: u64,
    }
    impl<W: Write> Write for Hashing<W> {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            let n = self.inner.write(b)?;
            self.hash.update(&b[..n]);
            self.n += n as u64;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }
    let mut out = Hashing { inner: io::BufWriter::new(std::fs::File::create(dst)?), hash: Sha256::new(), n: 0 };
    if compress {
        let mut enc = zstd::Encoder::new(&mut out, 3)?;
        enc.multithread(std::thread::available_parallelism().map_or(1, |n| n.get()).min(ZSTD_WORKERS) as u32)?;
        while let Some(chunk) = rx.blocking_recv() {
            enc.write_all(&chunk)?;
        }
        enc.finish()?;
    } else {
        while let Some(chunk) = rx.blocking_recv() {
            out.write_all(&chunk)?;
        }
    }
    out.flush()?;
    Ok((out.n, hex::encode(out.hash.finalize())))
}

/// What an upload makes of the agent's tar.
struct Output {
    file_type: String,
    file_format: &'static str,
    filename: &'static str,
    path: tempfile::TempPath,
    files: u64,
}

/// Split the agent's tar into the archive (a zip) and the reports (each
/// file of a report gzipped, the members one after the other). Outputs
/// with no file are left out.
fn split_artifacts(tar_path: &Path, a: &Artifacts, tmp: &Path) -> Result<Vec<Output>> {
    use zip::write::SimpleFileOptions;
    let archive_sel = a.archive.as_ref().map(Selection::new);
    let reports: Vec<(String, Selection)> = a
        .reports
        .iter()
        .map(|r| (r.file_type.clone(), Selection::new(&forgust_runner_protocol::job::Paths { paths: r.paths.clone(), exclude: vec![] })))
        .collect();
    let spool = || tempfile::Builder::new().prefix("out-").tempfile_in(tmp).map(|f| f.into_temp_path());

    let mut zip: Option<(zip::ZipWriter<io::BufWriter<std::fs::File>>, tempfile::TempPath, u64)> = None;
    let mut gz: Vec<Option<(io::BufWriter<std::fs::File>, tempfile::TempPath, u64)>> = reports.iter().map(|_| None).collect();

    let file = std::fs::File::open(tar_path)?;
    let mut t = tar::Archive::new(io::BufReader::new(&file));
    for entry in t.entries()? {
        let mut e = entry?;
        let name = e.path()?.to_string_lossy().trim_end_matches('/').to_string();
        let h = e.header().clone();
        let ty = h.entry_type();
        let mode = h.mode().unwrap_or(0o644);
        let regular = ty.is_file() || ty.is_contiguous();
        let in_archive = archive_sel.as_ref().is_some_and(|s| s.takes(&name));
        let in_reports: Vec<usize> =
            if regular { reports.iter().enumerate().filter(|(_, (_, s))| s.takes(&name)).map(|(i, _)| i).collect() } else { vec![] };
        if !in_archive && in_reports.is_empty() {
            continue;
        }
        // a report's file is spooled to disk, not held (a SCIP index can weigh
        // gigabytes): it may go to the archive and to more than one report
        let spooled = if in_reports.is_empty() {
            None
        } else {
            let path = spool()?;
            io::copy(&mut e, &mut io::BufWriter::new(std::fs::File::create(&path)?))?;
            Some(path)
        };
        let reopen = |p: &tempfile::TempPath| std::fs::File::open(p).map(io::BufReader::new);
        if in_archive {
            if zip.is_none() {
                let path = spool()?;
                zip = Some((zip::ZipWriter::new(io::BufWriter::new(std::fs::File::create(&path)?)), path, 0));
            }
            let (z, _, files) = zip.as_mut().expect("just made");
            let mtime = h.mtime().ok().and_then(|t| zip_time(t as i64)).unwrap_or_default();
            let opts = SimpleFileOptions::default().unix_permissions(mode).last_modified_time(mtime);
            if ty.is_dir() {
                z.add_directory(&name, opts)?;
            } else if ty.is_symlink() {
                let target = e.link_name()?.map(|t| t.to_string_lossy().into_owned()).unwrap_or_default();
                z.add_symlink(&name, &target, opts)?;
                *files += 1;
            } else if regular {
                let size = h.size()?;
                let ext = name.rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase()).unwrap_or_default();
                let stored = COMPRESSED.contains(&ext.as_str()) || (size >= SAMPLED_FROM && !shrinks(&file, e.raw_file_position(), size)?);
                let opts = if stored {
                    opts.compression_method(zip::CompressionMethod::Stored)
                } else {
                    opts.compression_method(zip::CompressionMethod::Deflated).compression_level(Some(1))
                };
                z.start_file(&name, opts.large_file(size >= u64::from(u32::MAX)))?;
                match &spooled {
                    Some(p) => io::copy(&mut reopen(p)?, z)?,
                    None => io::copy(&mut e, z)?,
                };
                *files += 1;
            }
        }
        for i in in_reports {
            if gz[i].is_none() {
                let path = spool()?;
                gz[i] = Some((io::BufWriter::new(std::fs::File::create(&path)?), path, 0));
            }
            let (w, _, files) = gz[i].as_mut().expect("just made");
            // one gzip member per file: the server reads them one after the other
            let mut member = flate2::write::GzEncoder::new(w, flate2::Compression::fast());
            if let Some(p) = &spooled {
                io::copy(&mut reopen(p)?, &mut member)?;
            }
            member.finish()?;
            *files += 1;
        }
    }

    let mut out = Vec::new();
    if let Some((z, path, files)) = zip {
        z.finish()?.flush()?;
        out.push(Output { file_type: "archive".into(), file_format: "zip", filename: "artifacts.zip", path, files });
    }
    for ((file_type, _), g) in reports.iter().zip(gz) {
        if let Some((mut w, path, files)) = g {
            w.flush()?;
            out.push(Output {
                file_type: file_type.clone(),
                file_format: "gzip",
                filename: forgust_runner_protocol::job::report_file_name(file_type),
                path,
                files,
            });
        }
    }
    Ok(out)
}

/// Whether deflate makes the `size` bytes at `start` of `file` smaller by a
/// twentieth or more, going by samples of them.
fn shrinks(file: &std::fs::File, start: u64, size: u64) -> io::Result<bool> {
    use std::os::unix::fs::FileExt;
    let mut sampled = Vec::with_capacity(SAMPLES as usize * SAMPLE);
    let mut sample = [0; SAMPLE];
    for i in 0..SAMPLES {
        // the first at its start, the last at its end
        let at = (size - SAMPLE as u64) / (SAMPLES - 1) * i;
        file.read_exact_at(&mut sample, start + at)?;
        sampled.extend_from_slice(&sample);
    }
    let mut deflated = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    deflated.write_all(&sampled)?;
    Ok(deflated.finish()?.len() < sampled.len() / 20 * 19)
}

fn zip_time(unix: i64) -> Option<zip::DateTime> {
    use chrono::{Datelike, Timelike};
    let t = chrono::DateTime::from_timestamp(unix, 0)?;
    zip::DateTime::from_date_and_time(t.year() as u16, t.month() as u8, t.day() as u8, t.hour() as u8, t.minute() as u8, t.second() as u8)
        .ok()
}

/// The zips, one after the other, as one tar sent in chunks. Entries named
/// outside the workspace (`..`, absolute) are skipped. How many files.
fn zips_to_tar(zips: &[(String, tempfile::TempPath)], tx: mpsc::Sender<Bytes>) -> Result<u64> {
    let mut out = tar::Builder::new(ChunkWriter::new(tx));
    let mut files = 0;
    for (_, path) in zips {
        let mut z = zip::ZipArchive::new(io::BufReader::new(std::fs::File::open(path)?))?;
        for i in 0..z.len() {
            let mut f = z.by_index(i)?;
            let Some(name) = f.enclosed_name() else { continue };
            let mode = f.unix_mode().unwrap_or(if f.is_dir() { 0o755 } else { 0o644 });
            let mut h = tar::Header::new_gnu();
            h.set_mode(mode & 0o7777);
            h.set_mtime(SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
            if f.is_dir() {
                h.set_entry_type(tar::EntryType::Directory);
                h.set_size(0);
                out.append_data(&mut h, &name, io::empty())?;
            } else if f.is_symlink() {
                let mut target = String::new();
                f.read_to_string(&mut target)?;
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                out.append_link(&mut h, &name, &target)?;
                files += 1;
            } else {
                h.set_entry_type(tar::EntryType::Regular);
                h.set_size(f.size());
                out.append_data(&mut h, &name, &mut f)?;
                files += 1;
            }
        }
    }
    out.into_inner()?.flush()?;
    Ok(files)
}

/// Writes in chunks to the agent's channel (blocking: from a blocking task).
pub(crate) struct ChunkWriter {
    tx: mpsc::Sender<Bytes>,
    buf: Vec<u8>,
}

impl ChunkWriter {
    pub(crate) fn new(tx: mpsc::Sender<Bytes>) -> Self {
        Self { tx, buf: Vec::with_capacity(CHUNK) }
    }
}

impl Write for ChunkWriter {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(b);
        if self.buf.len() >= CHUNK {
            self.flush()?;
        }
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            let chunk = Bytes::from(std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK)));
            self.tx.blocking_send(chunk).map_err(|_| io::Error::other("the job ended"))?;
        }
        Ok(())
    }
}

pub(crate) fn copy_chunks(r: &mut impl Read, tx: &mpsc::Sender<Bytes>) -> io::Result<()> {
    let mut w = ChunkWriter::new(tx.clone());
    io::copy(r, &mut w)?;
    w.flush()
}

// ---------------------------------------------------------------- this host's caches

/// A function or action a job used this recently is never evicted: a job
/// may be sending it to its container.
const IN_USE: Duration = Duration::from_secs(600);

/// Caches on this host: `<dir>/<project>/<key>.tar.zst`, used ones touched;
/// with the functions and actions kept under `<dir>/.functions` and
/// `<dir>/.actions`, which share their size and age limits.
/// What [`LocalCache`] keeps in one file or folder.
#[derive(Clone, Copy)]
enum Kept {
    /// A project's jobs'.
    Cache {
        project: i64,
    },
    Function,
    Action,
}

struct LocalCache {
    dir: PathBuf,
    max_bytes: u64,
    max_age: Duration,
    /// What's kept, as of the last eviction.
    usage: std::sync::Mutex<CacheUsage>,
    /// How many actions' folders evictions removed.
    actions_removed: std::sync::atomic::AtomicU64,
    /// The sha256 (hex) of the caches put or read since the start, by file:
    /// one kept unchanged isn't read whole at every job.
    sums: std::sync::Mutex<std::collections::HashMap<PathBuf, String>>,
}

impl LocalCache {
    fn new(dir: PathBuf, max_bytes: u64, max_age: Duration) -> Self {
        Self { dir, max_bytes, max_age, usage: Default::default(), actions_removed: Default::default(), sums: Default::default() }
    }

    fn path(&self, project: i64, key: &str) -> PathBuf {
        self.dir.join(project.to_string()).join(format!("{}.tar.zst", encode(key)))
    }

    fn hit(&self, project: i64, key: &str) -> Option<PathBuf> {
        let p = self.path(project, key);
        let f = std::fs::File::options().write(true).open(&p).ok()?;
        let _ = f.set_modified(SystemTime::now());
        Some(p)
    }

    /// For a restore's fallbacks: the cache of `project`, in `scope`, whose
    /// key starts with the earliest of `prefixes` that any key does, the
    /// most recently used of those; marked as used. Its key and file. One
    /// pass over the project's folder.
    fn fallback(&self, project: i64, prefixes: &[String], scope: &str) -> Option<(String, PathBuf)> {
        let dir = self.dir.join(project.to_string());
        // (the first prefix it matches, last use, key, file): the earliest
        // prefix wins, then the newest
        let mut best: Option<(std::cmp::Reverse<usize>, SystemTime, String, PathBuf)> = None;
        for e in std::fs::read_dir(&dir).ok()?.flatten() {
            let name = e.file_name();
            let Some(key) = name.to_str().and_then(|n| n.strip_suffix(".tar.zst")).and_then(decode) else { continue };
            let Some(i) = prefixes.iter().position(|p| cache_key_falls_back(&key, p, scope)) else { continue };
            let Ok(meta) = e.metadata() else { continue };
            let at = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let rank = (std::cmp::Reverse(i), at, key);
            if meta.is_file() && best.as_ref().is_none_or(|(r, t, k, _)| (&rank.0, &rank.1, &rank.2) > (r, t, k)) {
                best = Some((rank.0, rank.1, rank.2, e.path()));
            }
        }
        let (_, _, key, path) = best?;
        self.hit(project, &key).map(|_| (key, path))
    }

    /// Keep `from`, of this `sha256`, as the cache (replacing it at once, for
    /// jobs restoring it now).
    fn put(&self, project: i64, key: &str, from: tempfile::TempPath, sha256: &str) -> Result<PathBuf> {
        let p = self.path(project, key);
        std::fs::create_dir_all(p.parent().expect("in a project's dir"))?;
        // held over both: a sum is always its file's
        let mut sums = self.sums.lock().unwrap_or_else(|e| e.into_inner());
        from.persist(&p).map_err(|e| e.error)?;
        sums.insert(p.clone(), sha256.to_owned());
        Ok(p)
    }

    /// The size and sha256 of the cache at `path`, read whole only the first
    /// time.
    fn sum(&self, path: &Path) -> io::Result<(u64, String)> {
        let mut file = {
            let sums = self.sums.lock().unwrap_or_else(|e| e.into_inner());
            let file = std::fs::File::open(path)?;
            if let Some(sum) = sums.get(path) {
                return Ok((file.metadata()?.len(), sum.clone()));
            }
            file
        };
        let mut hash = Sha256::new();
        let size = io::copy(&mut file, &mut crate::node::HashWriter(&mut hash))?;
        let sum = hex::encode(hash.finalize());
        // unless another was put there meanwhile
        self.sums.lock().unwrap_or_else(|e| e.into_inner()).entry(path.to_owned()).or_insert_with(|| sum.clone());
        Ok((size, sum))
    }

    /// Drop caches, functions and actions unused for too long, then the
    /// least recently used past the size; note what's left. `keep`, the one a
    /// job is about to send or unpack, stays even past the size (the next
    /// eviction drops it), and so do functions and actions used in the last
    /// [`IN_USE`].
    fn evict(&self, keep: Option<&Path>) {
        // (last use, bytes, path, what it is)
        let mut all: Vec<(SystemTime, u64, PathBuf, Kept)> = Vec::new();
        let Ok(projects) = std::fs::read_dir(&self.dir) else { return };
        for p in projects.flatten() {
            let name = p.file_name().to_string_lossy().into_owned();
            let folders = match name.as_str() {
                crate::functions::FUNCTIONS => Some(Kept::Function),
                crate::functions::ACTIONS => Some(Kept::Action),
                _ => None,
            };
            if let Some(what) = folders {
                let Ok(kept) = std::fs::read_dir(p.path()) else { continue };
                // what's still unpacking has no marker yet: not counted
                all.extend(kept.flatten().filter_map(|d| {
                    let (used, size) = crate::functions::kept(&d.path())?;
                    Some((used, size, d.path(), what))
                }));
                continue;
            }
            if name.starts_with('.') {
                continue;
            }
            let Ok(files) = std::fs::read_dir(p.path()) else { continue };
            let project = name.parse().unwrap_or_default();
            for f in files.flatten() {
                if let Ok(m) = f.metadata() {
                    all.push((m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), f.path(), Kept::Cache { project }));
                }
            }
        }
        all.sort_by_key(|f| std::cmp::Reverse(f.0));
        let now = SystemTime::now();
        let (mut seen, mut left) = (0u64, CacheUsage { max_bytes: self.max_bytes, ..CacheUsage::default() });
        let (mut parts, mut projects) = (CacheParts::default(), std::collections::HashMap::<i64, CachePart>::new());
        for (at, size, path, what) in all {
            let folder = !matches!(what, Kept::Cache { .. });
            let unused = now.duration_since(at).unwrap_or_default();
            let old = unused > self.max_age;
            seen += size;
            let removable = keep != Some(path.as_path()) && !(folder && unused < IN_USE);
            if (old || seen > self.max_bytes) && removable {
                let removed = if folder { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
                if removed.is_ok() {
                    self.sums.lock().unwrap_or_else(|e| e.into_inner()).remove(&path);
                    if matches!(what, Kept::Action) {
                        self.actions_removed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    continue;
                }
            }
            left.bytes += size;
            left.entries += 1;
            match what {
                Kept::Function => parts.functions.add(size),
                Kept::Action => parts.actions.add(size),
                Kept::Cache { project } => {
                    parts.jobs.add(size);
                    projects.entry(project).or_default().add(size);
                }
            }
        }
        left.parts = Some(parts);
        left.projects =
            projects.into_iter().map(|(project_id, p)| ProjectCaches { project_id, bytes: p.bytes, entries: p.entries }).collect();
        left.projects.sort_by_key(|p| (std::cmp::Reverse(p.bytes), p.project_id));
        left.projects.truncate(MAX_CACHE_PROJECTS);
        *self.usage.lock().unwrap_or_else(|e| e.into_inner()) = left;
    }
}

/// "1 file", "3 files".
fn count_files(n: u64) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}

fn human(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

fn secs(d: Duration) -> String {
    format!("{:.1} s", d.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use forgust_runner_protocol::job::{Paths, Report};

    fn tar_of(files: &[(&str, impl AsRef<[u8]>)]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for (name, body) in files {
            let body = body.as_ref();
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_mtime(1_700_000_000);
            b.append_data(&mut h, name, body).unwrap();
        }
        b.into_inner().unwrap()
    }

    /// Bytes that don't compress.
    fn noise(len: usize) -> Vec<u8> {
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()
        };
        std::iter::repeat_with(&mut next).flatten().take(len).collect()
    }

    /// A big file that doesn't compress is stored in the archive, whatever its
    /// name; one that does in part isn't, nor a small one.
    #[test]
    fn a_big_file_that_does_not_compress_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("in.tar");
        let half: Vec<u8> = noise(1 << 20).into_iter().chain(std::iter::repeat_n(b'a', 1 << 20)).collect();
        let files = [("out/noise", noise(2 << 20)), ("out/half", half), ("out/small", noise(1 << 10)), ("out/text", vec![b'a'; 2 << 20])];
        std::fs::write(&path, tar_of(&files)).unwrap();
        // one read for a report too, as its archive's copy comes from a spool
        let a = Artifacts {
            archive: Some(Paths { paths: vec!["out".into()], exclude: vec![] }),
            reports: vec![Report { file_type: "junit".into(), paths: vec!["out/noise".into()] }],
            expire_in: None,
        };
        let out = split_artifacts(&path, &a, dir.path()).unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&out[0].path).unwrap()).unwrap();
        for (name, body) in &files {
            let mut f = z.by_name(name).unwrap();
            assert_eq!(f.compression() == zip::CompressionMethod::Stored, *name == "out/noise", "{name}");
            let mut got = Vec::new();
            f.read_to_end(&mut got).unwrap();
            assert!(got == *body, "{name}");
        }
    }

    #[test]
    fn an_upload_splits_into_the_archive_and_reports() {
        let dir = tempfile::tempdir().unwrap();
        let tar = dir.path().join("in.tar");
        std::fs::write(&tar, tar_of(&[("out/app", "binary"), ("out/logo.png", "png"), ("junit-a.xml", "<a/>"), ("junit-b.xml", "<b/>")]))
            .unwrap();
        let a = Artifacts {
            archive: Some(Paths { paths: vec!["out".into(), "junit-a.xml".into()], exclude: vec![] }),
            reports: vec![
                Report { file_type: "junit".into(), paths: vec!["junit-*.xml".into()] },
                Report { file_type: "dotenv".into(), paths: vec!["none.env".into()] },
            ],
            expire_in: None,
        };
        let out = split_artifacts(&tar, &a, dir.path()).unwrap();
        let kinds: Vec<(&str, u64)> = out.iter().map(|o| (o.file_type.as_str(), o.files)).collect();
        assert_eq!(kinds, [("archive", 3), ("junit", 2)]);

        let mut z = zip::ZipArchive::new(std::fs::File::open(&out[0].path).unwrap()).unwrap();
        let mut names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().unwrap().to_string()).collect();
        names.sort();
        assert_eq!(names, ["junit-a.xml", "out/app", "out/logo.png"]);
        assert_eq!(z.by_name("out/logo.png").unwrap().compression(), zip::CompressionMethod::Stored);
        let mut app = String::new();
        z.by_name("out/app").unwrap().read_to_string(&mut app).unwrap();
        assert_eq!(app, "binary");

        let mut reports = String::new();
        flate2::read::MultiGzDecoder::new(std::fs::File::open(&out[1].path).unwrap()).read_to_string(&mut reports).unwrap();
        assert_eq!(reports, "<a/><b/>");
    }

    #[test]
    fn a_zip_comes_back_as_a_tar() {
        let dir = tempfile::tempdir().unwrap();
        let tar = dir.path().join("in.tar");
        std::fs::write(&tar, tar_of(&[("dist/app", "bin"), ("dist/sub/x.txt", "x")])).unwrap();
        let a = Artifacts { archive: Some(Paths { paths: vec!["dist".into()], exclude: vec![] }), ..Default::default() };
        let mut out = split_artifacts(&tar, &a, dir.path()).unwrap();
        let zip = out.remove(0).path;

        let (tx, mut rx) = mpsc::channel(64);
        let files = zips_to_tar(&[("build".into(), zip)], tx).unwrap();
        assert_eq!(files, 2);
        let mut bytes = Vec::new();
        while let Ok(c) = rx.try_recv() {
            bytes.extend_from_slice(&c);
        }
        let mut t = tar::Archive::new(&bytes[..]);
        let got: Vec<(String, String)> = t
            .entries()
            .unwrap()
            .map(|e| {
                let mut e = e.unwrap();
                let name = e.path().unwrap().to_string_lossy().into_owned();
                let mut s = String::new();
                e.read_to_string(&mut s).unwrap();
                (name, s)
            })
            .collect();
        assert_eq!(got, [("dist/app".into(), "bin".into()), ("dist/sub/x.txt".into(), "x".into())]);
    }

    #[test]
    fn caches_round_trip_and_are_evicted_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("in.tar");
        std::fs::write(&src, tar_of(&[("target/a", "aaaa")])).unwrap();
        let dst = dir.path().join("c.tar.zst");
        let (tx, rx) = mpsc::channel(8);
        for piece in std::fs::read(&src).unwrap().chunks(512) {
            tx.try_send(Bytes::copy_from_slice(piece)).unwrap();
        }
        drop(tx);
        let (size, sha) = write_spool(rx, &dst, true).unwrap();
        assert_eq!(size, std::fs::metadata(&dst).unwrap().len());
        assert_eq!(sha, hex::encode(Sha256::digest(std::fs::read(&dst).unwrap())));
        let mut back = Vec::new();
        zstd::Decoder::new(std::fs::File::open(&dst).unwrap()).unwrap().read_to_end(&mut back).unwrap();
        assert_eq!(back, std::fs::read(&src).unwrap());

        let cache = LocalCache::new(dir.path().join("cache"), 10, Duration::from_secs(3600));
        for (i, key) in ["old", "new"].iter().enumerate() {
            let f = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
            std::fs::write(f.path(), "123456").unwrap();
            let p = cache.put(7, key, f.into_temp_path(), "00").unwrap();
            let at = SystemTime::now() - Duration::from_secs(60 - i as u64);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(at).unwrap();
        }
        cache.evict(None);
        assert!(cache.hit(7, "new").is_some());
        assert!(cache.hit(7, "old").is_none(), "12 bytes is past 10: the least recently used goes");
        let own = CachePart { bytes: 6, entries: 1 };
        let usage = CacheUsage {
            bytes: 6,
            entries: 1,
            max_bytes: 10,
            parts: Some(CacheParts { jobs: own, ..CacheParts::default() }),
            mirrors: None,
            projects: vec![ProjectCaches { project_id: 7, bytes: 6, entries: 1 }],
        };
        assert_eq!(*cache.usage.lock().unwrap(), usage);
        // one past the size on its own stays while its job sends it
        let f = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        std::fs::write(f.path(), "x".repeat(20)).unwrap();
        let big = cache.put(7, "big", f.into_temp_path(), "00").unwrap();
        cache.evict(Some(&big));
        assert!(big.exists());
        cache.evict(None);
        assert!(!big.exists());
        assert_eq!(cache.path(7, "a b/c"), dir.path().join("cache/7/a%20b%2Fc.tar.zst"));
    }

    #[test]
    fn a_restore_falls_back_to_the_newest_of_a_prefix_in_its_scope() {
        use forgust_runner_protocol::transfer::scoped_cache_key;
        let dir = tempfile::tempdir().unwrap();
        let cache = LocalCache::new(dir.path().join("cache"), 1 << 30, Duration::from_secs(3600));
        let now = SystemTime::now();
        let keep = |key: &str, ago: u64| {
            let f = tempfile::NamedTempFile::new_in(dir.path()).unwrap().into_temp_path();
            let p = cache.put(7, &scoped_cache_key(key, false), f, "00").unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(now - Duration::from_secs(ago)).unwrap();
        };
        keep("linux-cargo-old", 600);
        keep("linux-cargo-new", 60);
        keep("linux-npm/x y", 10);
        let protected = tempfile::NamedTempFile::new_in(dir.path()).unwrap().into_temp_path();
        cache.put(7, &scoped_cache_key("linux-cargo-newest", true), protected, "00").unwrap();
        let (key, path) = cache.fallback(7, &["linux-cargo-".into()], "-non_protected").unwrap();
        assert_eq!(key, scoped_cache_key("linux-cargo-new", false), "the newest of its scope; never the protected one");
        assert!(path.exists());
        // a key with characters `encode` escapes comes back whole
        assert_eq!(cache.fallback(7, &["linux-npm/".into()], "-non_protected").unwrap().0, scoped_cache_key("linux-npm/x y", false));
        assert!(cache.fallback(7, &["macos-".into()], "-non_protected").is_none());
        // the first prefix that matches anything wins over a newer match of a later one
        let (key, _) = cache.fallback(7, &["macos-".into(), "linux-cargo-".into(), "linux-npm/".into()], "-non_protected").unwrap();
        assert_eq!(key, scoped_cache_key("linux-cargo-new", false));
        assert!(cache.fallback(8, &["linux-".into()], "-non_protected").is_none(), "another project's");
        assert_eq!(decode(&encode("a/b %c")).as_deref(), Some("a/b %c"));
        assert_eq!(decode("%zz"), None);
    }

    #[test]
    fn functions_and_actions_share_the_cache_size() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cache");
        let cache = LocalCache::new(root.clone(), 100, Duration::from_secs(30 * 86400));
        let now = SystemTime::now();
        // (folder, bytes its marker says, used this long ago)
        let kept = |path: &str, bytes: u64, ago: u64| {
            let d = root.join(path);
            std::fs::create_dir_all(&d).unwrap();
            let done = d.join(crate::functions::DONE);
            std::fs::write(&done, bytes.to_string()).unwrap();
            std::fs::File::options().write(true).open(&done).unwrap().set_modified(now - Duration::from_secs(ago)).unwrap();
            d
        };
        let old_action = kept(".actions/aaaa", 40, 7200);
        let function = kept(".functions/sha256-bbbb", 40, 3600);
        let busy_action = kept(".actions/cccc", 50, 60);
        let unpacking = root.join(".actions/.incoming-x/fs");
        std::fs::create_dir_all(&unpacking).unwrap();
        std::fs::write(unpacking.join("big"), vec![0u8; 500]).unwrap();
        let f = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        std::fs::write(f.path(), "x".repeat(30)).unwrap();
        let c = cache.put(7, "deps", f.into_temp_path(), "00").unwrap();
        std::fs::File::options().write(true).open(&c).unwrap().set_modified(now - Duration::from_secs(1800)).unwrap();

        // newest first: the busy action (50), the cache (80), then past 100: the
        // function and the old action go; what's unpacking isn't counted
        cache.evict(None);
        assert!(busy_action.exists() && c.exists() && unpacking.exists());
        assert!(!function.exists() && !old_action.exists());
        let usage = cache.usage.lock().unwrap().clone();
        assert_eq!((usage.bytes, usage.entries, usage.max_bytes), (80, 2, 100));
        let part = |bytes, entries| CachePart { bytes, entries };
        assert_eq!(usage.parts, Some(CacheParts { jobs: part(30, 1), functions: part(0, 0), actions: part(50, 1) }));
        assert_eq!(usage.projects, [ProjectCaches { project_id: 7, bytes: 30, entries: 1 }], "actions are no project's");

        // used moments ago, an action stays even past the size (a job may be
        // sending it); a cache doesn't
        let cache = LocalCache::new(root.clone(), 10, Duration::from_secs(30 * 86400));
        cache.evict(None);
        assert!(busy_action.exists() && !c.exists());
        // unused for longer than `max_age_days`, it goes like a cache
        let cache = LocalCache::new(root.clone(), 1000, Duration::from_secs(1));
        kept(".actions/cccc", 50, 3600);
        cache.evict(None);
        assert!(!busy_action.exists());
    }

    /// The server's side of shared caches, over HTTP.
    #[derive(Default)]
    struct Server {
        /// Another runner could use the project's caches.
        wanted: std::sync::atomic::AtomicBool,
        /// The caches announced (their sha256), by upload.
        announced: std::sync::Mutex<Vec<String>>,
        /// What it holds, in the order it came.
        held: std::sync::Mutex<Vec<String>>,
        /// How long the bytes of each upload take, the first ones'.
        slow: std::sync::Mutex<std::collections::VecDeque<Duration>>,
    }

    impl Server {
        async fn start(self: &Arc<Self>) -> String {
            let me = self.clone();
            crate::test_http::serve(move |head, body| {
                let me = me.clone();
                async move { me.answer(&head, &body).await }
            })
            .await
        }

        async fn answer(&self, head: &str, body: &[u8]) -> crate::test_http::Answer {
            let nothing = |headers: String| ("204 No Content", headers, vec![]);
            let path = head.split(' ').nth(1).unwrap();
            if path.starts_with("/put/") {
                let slow = self.slow.lock().unwrap().pop_front();
                tokio::time::sleep(slow.unwrap_or_default()).await;
                return nothing(String::new());
            }
            let mut announced = self.announced.lock().unwrap();
            let mut held = self.held.lock().unwrap();
            if let Some(upload) = path.strip_suffix("/done") {
                let id: usize = upload.rsplit('/').next().unwrap().parse().unwrap();
                held.push(announced[id].clone());
                return nothing(String::new());
            }
            let UploadRequest::Cache { sha256, .. } = serde_json::from_slice(body).unwrap() else { panic!("a cache") };
            if !self.wanted.load(std::sync::atomic::Ordering::Relaxed) {
                return nothing(format!("{CACHE_LOCAL_HEADER}: 1\r\n"));
            }
            if held.last() == Some(&sha256) {
                return nothing(String::new());
            }
            let id = announced.len() as i64;
            announced.push(sha256);
            let ticket = UploadTicket { id, url: format!("/put/{id}"), presigned: false };
            ("201 Created", String::new(), serde_json::to_vec(&ticket).unwrap())
        }
    }

    /// A runner of `server` keeping its caches in `dir`, a job, its log and
    /// the step that saves `deps`.
    async fn saving(server: &Arc<Server>, dir: &Path) -> (Arc<Transfers>, JobRef, Log, Step) {
        let cfg = format!(
            "url = \"{}\"\nrunner_id = 1\nkey_file = \"k\"\nname = \"r\"\n[cache]\ndir = {:?}\n",
            server.start().await,
            dir.join("cache")
        );
        let step = serde_json::json!({ "id": "save", "name": "save", "kind": "save_cache", "key": "deps", "files": { "paths": ["deps"] } });
        let job = JobRef { id: JobId(1), project_id: 7, token: "t".into() };
        let log = Log::new(job.id, mpsc::unbounded_channel().0);
        (Arc::new(Transfers::new(&toml::from_str(&cfg).unwrap()).unwrap()), job, log, serde_json::from_value(step).unwrap())
    }

    /// The job's step saves `body`.
    async fn save(t: &Arc<Transfers>, job: &JobRef, step: &Step, body: &str, log: &Log) {
        let out = t.outgoing(step).unwrap();
        out.write(tar_of(&[("deps/x", body)]).into()).await;
        assert!(t.save(job, step, out, None, 1, body.len() as u64, log).await);
    }

    #[tokio::test]
    async fn a_cache_left_unchanged_still_reaches_a_server_that_wants_it() {
        let (dir, server) = (tempfile::tempdir().unwrap(), Arc::new(Server::default()));
        let (t, job, log, step) = saving(&server, dir.path()).await;
        let held = || server.held.lock().unwrap().len();
        // the project's only runner: kept on this host
        save(&t, &job, &step, "old", &log).await;
        t.late_uploads(job.id).await;
        assert_eq!(held(), 0);
        // another came: the server gets this host's copy, once
        server.wanted.store(true, std::sync::atomic::Ordering::Relaxed);
        for _ in 0..2 {
            t.unchanged(&job, &step, &log).await;
            t.late_uploads(job.id).await;
            assert_eq!(held(), 1);
        }
        // known by its content after a restart too, not sent again
        t.cache.sums.lock().unwrap().clear();
        t.unchanged(&job, &step, &log).await;
        t.late_uploads(job.id).await;
        assert_eq!(held(), 1);
    }

    /// A job that restores a cache an earlier one still saves waits for it,
    /// by its key or a fallback; not for another project's, nor another key.
    #[tokio::test]
    async fn a_restore_waits_for_the_cache_still_being_saved() {
        let (dir, server) = (tempfile::tempdir().unwrap(), Arc::new(Server::default()));
        let (mut t, job, log, _) = saving(&server, dir.path()).await;
        Arc::get_mut(&mut t).unwrap().shared = false;
        let other = JobRef { project_id: job.project_id + 1, ..job.clone() };
        let waits = async |job: &JobRef, key: &str, fallbacks: &[&str]| {
            let c = Cache {
                key: key.into(),
                files: Paths { paths: vec!["deps".into()], exclude: vec![] },
                fallback_keys: fallbacks.iter().map(|k| k.to_string()).collect(),
            };
            tokio::time::timeout(Duration::from_millis(250), t.find_cache(job, &c, &log)).await.is_err()
        };
        let saved = "deps-a-non_protected";
        let first = t.saving.take(job.project_id, saved);
        assert!(waits(&job, saved, &[]).await);
        assert!(waits(&job, "deps-b-non_protected", &["deps-"]).await);
        assert!(!waits(&job, "deps-b-non_protected", &[]).await);
        assert!(!waits(&job, "deps-b-protected", &["deps-"]).await, "another scope");
        assert!(!waits(&other, saved, &[]).await);
        // a second save of the key takes its turn after the first, and is the
        // one to wait for
        let second = t.saving.take(job.project_id, saved);
        let comes = async |turn: &Turn| tokio::time::timeout(Duration::from_millis(50), turn.come()).await.is_ok();
        assert!(comes(&first).await && !comes(&second).await);
        drop(first);
        assert!(comes(&second).await && waits(&job, saved, &[]).await);
        drop(second);
        assert!(!waits(&job, saved, &[]).await);
    }

    /// A job starts while the last one's cache is still going up: when both
    /// save the same key, the server ends with the last saved.
    #[tokio::test]
    async fn the_server_keeps_the_last_cache_saved_under_a_key() {
        let (dir, server) = (tempfile::tempdir().unwrap(), Arc::new(Server::default()));
        server.wanted.store(true, std::sync::atomic::Ordering::Relaxed);
        server.slow.lock().unwrap().push_back(Duration::from_millis(300));
        let (t, job, log, step) = saving(&server, dir.path()).await;
        let next = JobRef { id: JobId(2), ..job.clone() };
        save(&t, &job, &step, "old", &log).await;
        save(&t, &next, &step, "new", &log).await;
        t.late_uploads(next.id).await;
        t.late_uploads(job.id).await;
        let last = t.cache.sum(&t.cache.path(7, "deps")).unwrap().1;
        assert_eq!(server.held.lock().unwrap().last(), Some(&last));
    }
}
