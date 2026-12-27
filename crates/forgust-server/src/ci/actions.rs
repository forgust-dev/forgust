//! GitHub-style actions from git repositories (RUN-19, ADR-0029 amendments 3
//! and 5). The server pins `uses: owner/repo@ref` and full URLs to a commit
//! when the pipeline is created, or when a runner asks for an action a
//! composite action uses; it fetches the repository at that commit once,
//! keeps a tar.zst of its files in the blob store (the caches' store, so S3
//! presigns), and serves it to the runners of the jobs that pinned it.
//!
//! Where a reference points:
//! - a full URL (`https://host/group/repo[//path]@ref`): exactly there;
//! - `owner/repo[/path]@ref`: `ci.actions_default`, one place and never a
//!   fallback: a forge's URL (`<url>/owner/repo`), `self:<group>` (this
//!   instance's `<group>/<owner>-<repo>`), or nowhere (empty: full URLs only).
//!
//! A repository of this instance is read from its storage, with what the
//! pipeline's user may read; another is asked over git's HTTP protocol, from
//! public addresses only unless `ci.action_sources_allow_local` (git is pinned
//! to the address checked, and follows no redirect). `ci.action_sources`
//! prefixes match the repository's URL without its scheme, by whole segments:
//! `github.com/actions` allows `https://github.com/actions/checkout`.
// handlers return the ready HTTP response to send when a request is refused
#![allow(clippy::result_large_err)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use forgust_db::ci_actions::{Use, UseKind};
use forgust_db::users::User;
use forgust_runner_protocol::job::{MAX_FUNCTIONS, PinKind, action_allowed};
use forgust_runner_protocol::transfer::{JOB_TOKEN_HEADER, ResolveAction, ResolvedAction};
use forgust_workflows::refs::ActionRef;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::auth::Principal;
use crate::auth::authz::{ProjectAction, can_project};
use crate::ci::transfers::internal;
use crate::state::AppState;

/// `git ls-remote` of a tag or branch.
const LS_REMOTE_TIMEOUT: Duration = Duration::from_secs(30);
/// Fetching a repository at a commit, and packing it.
const FETCH_TIMEOUT: Duration = Duration::from_secs(180);
/// Largest repository kept (its files, unpacked), and most entries in it.
const MAX_UNPACKED: u64 = 256 << 20;
/// Most a fetch may write to disk (packs and loose objects), checked while
/// it runs: past it, git is stopped.
const MAX_DOWNLOAD: u64 = 512 << 20;
/// How often a fetch's size is checked.
const WATCH_EVERY: Duration = Duration::from_millis(250);
const MAX_ENTRIES: u64 = 50_000;
/// Longest reference a runner may ask for.
pub(crate) const MAX_REFERENCE: usize = 1024;

/// A reference pinned: the repository's URL and the commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pinned {
    pub url: String,
    pub sha: String,
}

/// Whether `reference` names an action in a git repository.
pub(crate) fn is_git(reference: &str) -> bool {
    pin_kind(reference) == PinKind::Action
}

/// What a reference pinned as a job ran is, as the planner tells them apart.
pub(crate) fn pin_kind(reference: &str) -> PinKind {
    match ActionRef::parse(reference) {
        Ok(ActionRef::GitHub { .. } | ActionRef::Git { .. }) => PinKind::Action,
        Ok(ActionRef::Docker { .. }) => PinKind::Image,
        _ => PinKind::Function,
    }
}

/// The repository's URL a git action's `reference` points to.
pub(crate) fn url_of(state: &AppState, reference: &str) -> Option<String> {
    locate(state, reference).ok().map(|(url, _)| url)
}

/// List what `project_id`'s pipelines pinned (reference, digest) for the admin
/// area; `nested`: by an action as its job ran. Only a list: a failure is
/// logged, never the pipeline's or the job's.
pub(crate) async fn record_uses(state: &AppState, project_id: i64, nested: bool, pins: impl IntoIterator<Item = (&str, &str)>) {
    let uses: Vec<_> = pins
        .into_iter()
        // one longer doesn't fit in the table's key
        .filter(|(reference, _)| reference.len() <= MAX_REFERENCE)
        .map(|(reference, digest)| Use {
            reference: reference.to_owned(),
            kind: match pin_kind(reference) {
                PinKind::Action => UseKind::Action,
                PinKind::Image if nested => UseKind::ActionImage,
                PinKind::Image => UseKind::Image,
                PinKind::Function => UseKind::Function,
            },
            url: url_of(state, reference),
            digest: digest.to_owned(),
        })
        .collect();
    if uses.is_empty() {
        return;
    }
    if let Err(e) = forgust_db::ci_actions::used(&state.db, project_id, &uses).await {
        tracing::warn!(project = project_id, error = %e, "the actions a project uses not recorded");
    }
}

/// What `ci.action_sources` is matched against for `reference`: a git action's
/// repository now, an image's whole name (`alpine` is
/// `docker.io/library/alpine:latest`), a function as it is written.
pub(crate) fn source_of(state: &AppState, reference: &str) -> Result<String, String> {
    match ActionRef::parse(reference) {
        Ok(ActionRef::GitHub { .. } | ActionRef::Git { .. }) => locate(state, reference).map(|(url, _)| without_scheme(&url).to_owned()),
        Ok(ActionRef::Docker { image }) => forgust_oci::ImageRef::parse(&image).map(|i| i.canonical()).map_err(|e| e.to_string()),
        _ => Ok(reference.to_owned()),
    }
}

/// Whether a new pipeline may use `reference` by the sources set now (they may
/// have changed since it was pinned). An action's own image isn't checked.
pub(crate) fn allowed_now(state: &AppState, reference: &str, kind: UseKind) -> bool {
    kind == UseKind::ActionImage || source_of(state, reference).is_ok_and(|s| action_allowed(&state.cfg.ci.action_sources, &s))
}

fn external(state: &AppState) -> &str {
    state.cfg.server.external_url.trim_end_matches('/')
}

/// The repository's URL `reference` names (without `.git`) and its version;
/// Err: why it names none.
fn locate(state: &AppState, reference: &str) -> Result<(String, String), String> {
    match ActionRef::parse(reference)? {
        ActionRef::GitHub { owner, repo, path, git_ref } => {
            let default = state.cfg.ci.actions_default.trim();
            let url = if default.is_empty() {
                let path = path.map(|p| format!("//{p}")).unwrap_or_default();
                return Err(format!(
                    "this instance takes actions by their full URL, e.g. `uses: https://github.com/{owner}/{repo}{path}@{git_ref}`"
                ));
            } else if let Some(group) = default.strip_prefix("self:") {
                format!("{}/{}/{owner}-{repo}", external(state), group.trim_matches('/'))
            } else {
                format!("{}/{owner}/{repo}", default.trim_end_matches('/'))
            };
            Ok((url, git_ref))
        }
        ActionRef::Git { url, git_ref, .. } => {
            let url = url.trim_end_matches('/');
            Ok((url.strip_suffix(".git").unwrap_or(url).to_owned(), git_ref))
        }
        _ => Err("it isn't an action from a git repository".into()),
    }
}

/// Where a repository is.
enum Place {
    /// This instance's, by its full path.
    Own(String),
    Remote(url::Url),
}

fn place(state: &AppState, url: &str) -> Result<Place, String> {
    place_in(external(state), url)
}

/// [`place`], with this instance at `ext`.
fn place_in(ext: &str, url: &str) -> Result<Place, String> {
    // `get`: a URL with a multi-byte character where `ext` ends isn't ours
    if url.get(..ext.len()).is_some_and(|head| head.eq_ignore_ascii_case(ext))
        && let Some(path) = url[ext.len()..].strip_prefix('/')
    {
        return Ok(Place::Own(path.to_owned()));
    }
    // the rest (http(s), a host, no credentials, its addresses) when git is run
    match url::Url::parse(url) {
        Ok(u) if u.query().is_none() && u.fragment().is_none() => Ok(Place::Remote(u)),
        _ => Err(format!("`{url}` isn't a repository's http(s) URL")),
    }
}

/// A tag, branch or commit name that can go on git's command line.
fn valid_ref(r: &str) -> bool {
    !r.is_empty()
        && r.len() <= 255
        && !r.starts_with(['-', '/', '.'])
        && !r.ends_with(['/', '.'])
        && !r.ends_with(".lock")
        && !r.contains("..")
        && !r.contains("@{")
        && !r.bytes().any(|b| b < 0x20 || b == 0x7f || b" ~^:?*[\\".contains(&b))
}

/// A full commit id (sha1, or sha256 repositories).
pub(crate) use forgust_runner_protocol::job::is_commit;

/// Why pinning or fetching an action came to nothing.
#[derive(Debug)]
pub(crate) enum Failed {
    /// Something the workflow or the repository can change, as a sentence:
    /// `ci.action_sources`, no such repository or version, an internal
    /// address, too large.
    Refused(String),
    /// The server's own trouble.
    Internal(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for Failed {
    fn from(e: E) -> Self {
        Failed::Internal(e.into())
    }
}

fn refused<T>(why: impl Into<String>) -> Result<T, Failed> {
    Err(Failed::Refused(why.into()))
}

impl Failed {
    /// The server's trouble apart, a refusal as the answer.
    fn split<T>(r: Result<T, Failed>) -> anyhow::Result<Result<T, String>> {
        match r {
            Ok(v) => Ok(Ok(v)),
            Err(Failed::Refused(why)) => Ok(Err(why)),
            Err(Failed::Internal(e)) => Err(e),
        }
    }
}

/// Pin `reference` for a pipeline of `user`: the repository and the commit
/// its version is now. Err: why not, as a sentence (`ci.action_sources`, no
/// such repository or version, an internal address).
pub(crate) async fn pin(state: &AppState, user: Option<&User>, reference: &str) -> anyhow::Result<Result<Pinned, String>> {
    Failed::split(pin_reference(state, user, reference).await)
}

async fn pin_reference(state: &AppState, user: Option<&User>, reference: &str) -> Result<Pinned, Failed> {
    let (url, git_ref) = locate(state, reference).map_err(Failed::Refused)?;
    let sources = &state.cfg.ci.action_sources;
    if !action_allowed(sources, without_scheme(&url)) {
        let list = sources.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ");
        return refused(format!("actions may only come from {list} on this instance, not {url}"));
    }
    if !valid_ref(&git_ref) {
        return refused(format!("`{git_ref}` isn't a tag, branch or commit name"));
    }
    let place = place(state, &url).map_err(Failed::Refused)?;
    // what git will ask, as the URL parser made it, must be allowed too
    if let Place::Remote(u) = &place
        && !action_allowed(sources, without_scheme(u.as_str().trim_end_matches('/')))
    {
        return refused(format!("actions may only come from the sources this instance allows, not {u}"));
    }
    let sha = match place {
        Place::Own(path) => match own_commit(state, user, &path, &git_ref).await? {
            Some(sha) => sha,
            None => {
                return refused(format!(
                    "no tag, branch or commit `{git_ref}` in {url}, or the pipeline's user can't read that repository"
                ));
            }
        },
        Place::Remote(u) => remote_commit(state, &u, &git_ref).await?,
    };
    forgust_db::ci_actions::repo_pinned(&state.db, &url, &sha).await?;
    Ok(Pinned { url, sha })
}

fn without_scheme(url: &str) -> &str {
    url.split_once("://").map_or(url, |(_, rest)| rest)
}

/// This instance's project at `path` (an old path too, after a rename or a
/// move), if `user` may read its code; a private one reads as missing.
async fn own_project(state: &AppState, user: Option<&User>, path: &str) -> anyhow::Result<Option<forgust_db::projects::Project>> {
    let p = match crate::api::load_project(state, path).await {
        Ok(p) => p,
        Err(crate::error::ApiError::NotFound) => return Ok(None),
        Err(e) => return Err(anyhow::anyhow!("loading {path}: {e:?}")),
    };
    let principal = match user {
        Some(u) => Principal::member(u.clone()),
        None => Principal::Anonymous,
    };
    Ok(can_project(state, &principal, ProjectAction::ReadCode, &p).await?.then_some(p))
}

async fn own_commit(state: &AppState, user: Option<&User>, path: &str, git_ref: &str) -> anyhow::Result<Option<String>> {
    let Some(p) = own_project(state, user, path).await? else { return Ok(None) };
    let revs =
        if is_commit(git_ref) { vec![git_ref.to_owned()] } else { vec![format!("refs/tags/{git_ref}"), format!("refs/heads/{git_ref}")] };
    for rev in revs {
        match state.storage.resolve(p.id, &rev).await {
            Ok(Some(sha)) => return Ok(Some(sha)),
            Ok(None) | Err(forgust_storage::StorageError::Invalid(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

/// The commit a tag (peeled) or branch of a remote repository is at now.
async fn remote_commit(state: &AppState, u: &url::Url, git_ref: &str) -> Result<String, Failed> {
    if is_commit(git_ref) {
        // checked when it's fetched
        return Ok(git_ref.to_owned());
    }
    let (tag, branch) = (format!("refs/tags/{git_ref}"), format!("refs/heads/{git_ref}"));
    let out = git_remote(state, u, &["ls-remote", "--", u.as_str(), &tag, &branch], LS_REMOTE_TIMEOUT, None).await?;
    let out = String::from_utf8_lossy(&out);
    let lines: Vec<(&str, &str)> = out.lines().filter_map(|l| l.split_once('\t')).collect();
    let peeled = format!("{tag}^{{}}");
    match [peeled.as_str(), tag.as_str(), branch.as_str()]
        .iter()
        .find_map(|want| lines.iter().find(|(_, name)| name == want).map(|(sha, _)| sha.to_ascii_lowercase()))
        .filter(|sha| is_commit(sha))
    {
        Some(sha) => Ok(sha),
        None => refused(format!("no tag or branch `{git_ref}` in {u}")),
    }
}

/// Most of git's stdout read from a remote.
const MAX_GIT_OUTPUT: usize = 1 << 20;

/// git against a remote repository: the storage's settings for another
/// server (http(s) only, no credentials or redirects; mirrors use them too),
/// pinned to the addresses checked (public ones unless
/// `ci.action_sources_allow_local`), the instance's CA bundle, and no stall
/// longer than 30 s. In `cwd` when given.
async fn remote_command(state: &AppState, u: &url::Url, cwd: Option<&Path>) -> Result<tokio::process::Command, Failed> {
    let allow_local = state.cfg.ci.action_sources_allow_local;
    let (_, mut config) = crate::import::client::git_remote(u.as_str(), allow_local, vec![]).await.map_err(|e| match e {
        crate::import::model::SourceError::Refused(why) if why.starts_with("refused") => {
            Failed::Refused(format!("the repository at {u} is on an internal address"))
        }
        other => Failed::Refused(format!("the repository at {u}: {other}")),
    })?;
    config.extend([
        ("http.lowSpeedLimit".into(), "1000".into()),
        ("http.lowSpeedTime".into(), "30".into()),
        ("core.askPass".into(), String::new()),
    ]);
    let mut c = forgust_storage::remote_git(&state.cfg.storage.git_bin, u.as_str(), &config)
        .map_err(|e| Failed::Refused(format!("the repository at {u}: {e}")))?;
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    Ok(c)
}

/// git, outside any repository, for the server's own work on a fetched one.
fn local_command(state: &AppState, repo: &Path) -> tokio::process::Command {
    let mut c = forgust_storage::outside_git(&state.cfg.storage.git_bin);
    c.arg("--git-dir").arg(repo).stdin(std::process::Stdio::null());
    c
}

/// Run git against the remote `u`, with `args`, in a slot of the server's
/// git processes. Its stdout (at most [`MAX_GIT_OUTPUT`]); Err: a sentence.
/// With `watch`, git is stopped once what that folder holds passes
/// [`MAX_DOWNLOAD`].
async fn git_remote(state: &AppState, u: &url::Url, args: &[&str], timeout: Duration, watch: Option<&Path>) -> Result<Vec<u8>, Failed> {
    let mut cmd = remote_command(state, u, watch).await?;
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let _slot =
        forgust_storage::git_slot(timeout).await.map_err(|_| Failed::Refused("the server is too busy to fetch actions now".into()))?;
    let mut child = cmd.spawn().context("git")?;
    let run = async move {
        let (mut out, mut err) = (child.stdout.take().context("git: no stdout")?, child.stderr.take().context("git: no stderr")?);
        let (stdout, stderr) = tokio::join!(read_capped(&mut out, MAX_GIT_OUTPUT), read_capped(&mut err, 8 << 10));
        let status = child.wait().await.context("git")?;
        let stdout = stdout.context("git")?;
        if status.success() {
            return Ok(stdout);
        }
        let stderr = String::from_utf8_lossy(&stderr.unwrap_or_default()).into_owned();
        let last = stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it failed").trim();
        let last: String = last.trim_start_matches("fatal: ").chars().take(200).collect();
        refused(format!("the repository at {u} answered: {last}"))
    };
    // dropping `run` (a watch or the timeout won) drops git, which kills it
    let watched = async {
        match watch {
            Some(dir) => too_big(dir, MAX_DOWNLOAD).await,
            None => std::future::pending().await,
        }
    };
    let raced = async {
        tokio::select! {
            r = run => r,
            size = watched => refused(format!(
                "the repository at {u} is too large: its download passed {} MiB ({} MiB so far)",
                MAX_DOWNLOAD >> 20,
                size >> 20
            )),
        }
    };
    match tokio::time::timeout(timeout, raced).await {
        Ok(r) => r,
        Err(_) => refused(format!("the repository at {u} didn't answer in time")),
    }
}

/// Resolves, with the size seen, once what `dir` holds passes `max` bytes.
async fn too_big(dir: &Path, max: u64) -> u64 {
    loop {
        tokio::time::sleep(WATCH_EVERY).await;
        let d = dir.to_owned();
        let size = tokio::task::spawn_blocking(move || crate::services::quotas::dir_bytes(&d)).await.unwrap_or(0);
        if size > max {
            return size;
        }
    }
}

/// At most `max` bytes of `r`; more is an error.
async fn read_capped(r: &mut (impl AsyncRead + Unpin), max: usize) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let n = r.take(max as u64 + 1).read_to_end(&mut out).await?;
    if n > max {
        return Err(std::io::Error::other("too much output"));
    }
    Ok(out)
}

/// Where the copy of `url` at `sha` is kept (`forgust_db::admin::blob_key_status` knows it too).
pub fn store_key(url: &str, sha: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("ci/actions/{}/{sha}.tar.zst", hex::encode(Sha256::digest(url.as_bytes())))
}

/// One fetch of a repository at a time; the others wait for its copy.
static FETCHING: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);

/// The blob key of the server's copy of `url` at `sha`, fetched now unless
/// `fetched` (the row says it has one). Err: why it can't be had, as a
/// sentence.
async fn copy(state: &AppState, url: &str, sha: &str, fetched: bool) -> Result<String, Failed> {
    let key = store_key(url, sha);
    if fetched {
        return Ok(key);
    }
    let lock = FETCHING.lock().unwrap_or_else(|e| e.into_inner()).entry(key.clone()).or_default().clone();
    let got = {
        let _turn = lock.lock().await;
        // another request may have fetched it while this one waited
        match forgust_db::ci_actions::repo(&state.db, url, sha).await? {
            Some(true) => Ok(key.clone()),
            _ => fetch(state, url, sha, &key).await,
        }
    };
    let mut fetching = FETCHING.lock().unwrap_or_else(|e| e.into_inner());
    // ours and the map's: nobody else waits
    if Arc::strong_count(&lock) <= 2 {
        fetching.remove(&key);
    }
    got
}

/// Fetch `url` at `sha`, keep its tar.zst as `key`, and drop the oldest
/// copies past `ci.actions_store_max_mb`.
async fn fetch(state: &AppState, url: &str, sha: &str, key: &str) -> Result<String, Failed> {
    let tmp = tempfile::tempdir().context("a temporary directory")?;
    let packed = tmp.path().join("action.tar.zst");
    match place(state, url).map_err(Failed::Refused)? {
        Place::Own(path) => own_archive(state, &path, sha, &packed).await?,
        Place::Remote(u) => remote_archive(state, &u, sha, tmp.path(), &packed).await?,
    }
    let file = tokio::fs::File::open(&packed).await?;
    let stream = tokio_util::io::ReaderStream::new(file);
    let bytes = state.blobs.put_stream(key, Box::pin(stream)).await?;
    forgust_db::ci_actions::repo_fetched(&state.db, url, sha, i64::try_from(bytes).unwrap_or(i64::MAX)).await?;
    let max = i64::try_from(state.cfg.ci.actions_store_max_mb.saturating_mul(1 << 20)).unwrap_or(i64::MAX);
    for (old_url, old_sha) in forgust_db::ci_actions::evict_repos(&state.db, max).await? {
        let old = store_key(&old_url, &old_sha);
        if old != key
            && let Err(e) = state.blobs.delete(&old).await
        {
            tracing::warn!(key = %old, error = %e, "dropping an action's copy");
        }
    }
    Ok(key.to_owned())
}

/// This instance's repository at `path`, at `sha`, packed into `to`.
async fn own_archive(state: &AppState, path: &str, sha: &str, to: &Path) -> Result<(), Failed> {
    let p = match crate::api::load_project(state, path).await {
        Ok(p) => p,
        Err(_) => return refused(format!("the repository {path} is gone from this instance")),
    };
    let proc = match state.storage.archive(p.id, sha, forgust_storage::ArchiveFormat::Tar, "a").await {
        Ok(proc) => proc,
        Err(e) => return refused(format!("{path} at {sha} can't be read: {e}")),
    };
    let forgust_storage::ServiceProcess { stdout, mut child, slot, .. } = proc;
    let packed = pack(stdout, to).await;
    let status = child.wait().await?;
    drop(slot);
    match packed {
        Err(e) => Err(e),
        Ok(()) if status.success() => Ok(()),
        Ok(()) => refused(format!("no commit {sha} in {path}")),
    }
}

/// Fetch `u` at `sha` (only that commit, without history) into `dir`, then
/// pack its files into `to`.
async fn remote_archive(state: &AppState, u: &url::Url, sha: &str, dir: &Path, to: &Path) -> Result<(), Failed> {
    let repo = dir.join("repo.git");
    let mut init = forgust_storage::outside_git(&state.cfg.storage.git_bin);
    // the commit's own format: git 3 makes SHA-256 repositories by default
    let format = if sha.len() == 64 { "--object-format=sha256" } else { "--object-format=sha1" };
    let init =
        init.args(["init", "-q", "--bare", format]).arg(&repo).stdin(std::process::Stdio::null()).output().await.context("git init")?;
    if !init.status.success() {
        return Err(anyhow::anyhow!("git init failed").into());
    }
    let fetch = ["fetch", "-q", "--depth", "1", "--no-tags", "--", u.as_str(), sha];
    let mut fetch_args = vec!["--git-dir", repo.to_str().context("the fetch's folder")?];
    fetch_args.extend(fetch);
    git_remote(state, u, &fetch_args, FETCH_TIMEOUT, Some(&repo)).await.map_err(|e| match e {
        Failed::Refused(why) => Failed::Refused(format!("{why} (fetching commit {sha})")),
        other => other,
    })?;
    let _slot = forgust_storage::git_slot(FETCH_TIMEOUT)
        .await
        .map_err(|_| Failed::Refused("the server is too busy to fetch actions now".into()))?;
    let mut child = local_command(state, &repo)
        .args(["archive", "--format=tar", "--prefix=a/", sha])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("git archive")?;
    let out = child.stdout.take().context("git: no stdout")?;
    let packed = match tokio::time::timeout(FETCH_TIMEOUT, pack(Box::pin(out), to)).await {
        Ok(p) => p,
        Err(_) => return refused("packing the repository took too long"),
    };
    let status = child.wait().await.context("git archive")?;
    packed?;
    if !status.success() {
        return refused(format!("the repository at {u} has no commit {sha}"));
    }
    Ok(())
}

/// `git archive`'s tar from `r` repacked into `to` as it streams (no copy
/// of the raw tar), on a blocking thread; a tar larger than the files allowed
/// (plus headers) is refused.
async fn pack(r: std::pin::Pin<Box<dyn AsyncRead + Send + Unpin>>, to: &Path) -> Result<(), Failed> {
    let limit = MAX_UNPACKED + (64 << 20);
    let to = to.to_owned();
    let bridge = tokio_util::io::SyncIoBridge::new(r.take(limit + 1));
    tokio::task::spawn_blocking(move || repack(bridge, &to)).await.context("packing the repository")?.map_err(Failed::Refused)
}

/// `git archive`'s tar (under `a/`) as the tar.zst runners get: the
/// repository's files at its root, folders, files (modes 0644 or 0755) and
/// relative links only, within the limits.
fn repack(raw: impl std::io::Read, out: &Path) -> Result<(), String> {
    let io = |e: std::io::Error| format!("packing the repository: {e}");
    let mut archive = tar::Archive::new(raw);
    let enc = zstd::stream::Encoder::new(std::fs::File::create(out).map_err(io)?, 3).map_err(io)?;
    let mut b = tar::Builder::new(enc);
    let (mut entries, mut bytes) = (0u64, 0u64);
    for e in archive.entries().map_err(io)? {
        let mut e = e.map_err(io)?;
        let kind = e.header().entry_type();
        if !(kind.is_file() || kind.is_dir() || kind.is_symlink()) {
            // the pax header with the commit id, and anything odd
            continue;
        }
        let path = e.path().map_err(io)?.into_owned();
        let Ok(rel) = path.strip_prefix("a") else { continue };
        if rel.as_os_str().is_empty() {
            continue;
        }
        entries += 1;
        bytes += e.size();
        if entries > MAX_ENTRIES {
            return Err(format!("the repository has more than {MAX_ENTRIES} files"));
        }
        if bytes > MAX_UNPACKED {
            return Err(format!("the repository is larger than {} MiB", MAX_UNPACKED >> 20));
        }
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(kind);
        h.set_mtime(0);
        if kind.is_symlink() {
            let target = e.link_name().map_err(io)?.map(|t| t.into_owned()).unwrap_or_default();
            if target.is_absolute() || target.as_os_str().is_empty() {
                continue;
            }
            h.set_size(0);
            h.set_mode(0o777);
            b.append_link(&mut h, rel, &target).map_err(io)?;
        } else if kind.is_dir() {
            h.set_size(0);
            h.set_mode(0o755);
            b.append_data(&mut h, rel, std::io::empty()).map_err(io)?;
        } else {
            let exec = e.header().mode().map_err(io)? & 0o111 != 0;
            h.set_size(e.size());
            h.set_mode(if exec { 0o755 } else { 0o644 });
            b.append_data(&mut h, rel, &mut e).map_err(io)?;
        }
    }
    b.into_inner().map_err(io)?.finish().map_err(io)?;
    Ok(())
}

// ---------------------------------------------------------------- runners' endpoints

/// A refusal the runner logs as it is: a sentence, as plain text (not
/// `transfers::plain`'s JSON).
fn plain_text(status: StatusCode, msg: &str) -> Response {
    (status, [(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")], msg.to_owned()).into_response()
}

pub fn router() -> Router<AppState> {
    Router::new().route("/jobs/{id}/actions", post(resolve)).route("/jobs/{id}/actions/{sha}", get(download))
}

/// The running workflow job `id` the request's token belongs to.
async fn job(
    state: &AppState,
    id: i64,
    headers: &HeaderMap,
) -> Result<(Box<forgust_db::ci::Build>, forgust_workflows::PlannedJob), Response> {
    let token = headers.get(JOB_TOKEN_HEADER).and_then(|v| v.to_str().ok());
    let b = crate::ci::transfers::running_job(state, id, token).await?;
    let planned =
        crate::ci::workflows::planned_job(&b).ok_or_else(|| plain_text(StatusCode::FORBIDDEN, "This job isn't a workflow job."))?;
    Ok((b, planned))
}

/// Pin an action a composite action of the job uses: the job's own pin of
/// it, one made earlier in the job, or a new one (recorded for the job page).
async fn resolve(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<i64>,
    headers: HeaderMap,
    Json(req): Json<ResolveAction>,
) -> Result<Response, Response> {
    let (b, planned) = job(&state, id, &headers).await?;
    let r = req.reference.trim();
    if r.len() > MAX_REFERENCE || !is_git(r) {
        return Err(plain_text(
            StatusCode::BAD_REQUEST,
            "Only actions from git repositories (`owner/repo@ref` or a full URL) are pinned here.",
        ));
    }
    let answer = |sha: &str| Json(ResolvedAction { sha: sha.to_owned() }).into_response();
    // one commit per reference for the whole job
    if let Some((_, sha)) = planned
        .steps
        .iter()
        .filter_map(|s| s.kind.pin())
        .filter(|p| p.2 == PinKind::Action)
        .map(|(r, sha, _)| (r, sha))
        .find(|(own, sha)| *own == r && !sha.is_empty())
    {
        return Ok(answer(sha));
    }
    let nested = forgust_db::ci_actions::of_build(&state.db, b.id).await.map_err(internal)?;
    if let Some(p) = nested.iter().find(|p| p.reference == r) {
        return Ok(answer(&p.digest));
    }
    let too_many = || {
        plain_text(StatusCode::CONFLICT, &format!("the job already uses {MAX_FUNCTIONS} actions and functions, the most a job may use."))
    };
    let mut own: Vec<&str> = planned.steps.iter().filter_map(|s| s.kind.pin().map(|(r, _, _)| r)).collect();
    own.sort_unstable();
    own.dedup();
    if own.len() + nested.len() >= MAX_FUNCTIONS {
        return Err(too_many());
    }
    let user = match b.user_id {
        Some(u) => forgust_db::users::find(&state.db, u).await.map_err(internal)?,
        None => None,
    };
    match pin_reference(&state, user.as_ref(), r).await {
        Ok(p) => {
            let max = MAX_FUNCTIONS.saturating_sub(own.len()) as i64;
            forgust_db::ci_actions::add(&state.db, b.id, r, &p.sha, Some(&p.url), max).await.map_err(internal)?;
            // what was stored, not what was asked: another request of the job
            // may have pinned it first, or taken the last place
            let stored = forgust_db::ci_actions::of_build(&state.db, b.id).await.map_err(internal)?;
            match stored.into_iter().find(|s| s.reference == r) {
                Some(s) => {
                    record_uses(&state, b.project_id, true, [(r, s.digest.as_str())]).await;
                    Ok(answer(&s.digest))
                }
                None => Err(too_many()),
            }
        }
        Err(Failed::Refused(why)) => Err(plain_text(StatusCode::UNPROCESSABLE_ENTITY, &sentence(&why))),
        Err(Failed::Internal(e)) => Err(internal(e)),
    }
}

/// `why` as a sentence on its own: a capital and a full stop.
fn sentence(why: &str) -> String {
    let mut c = why.chars();
    let mut s = match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    };
    if !s.ends_with('.') {
        s.push('.');
    }
    s
}

/// The repository of one of the job's actions at `sha`, as a tar.zst.
async fn download(
    State(state): State<AppState>,
    UrlPath((id, sha)): UrlPath<(i64, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let (b, planned) = job(&state, id, &headers).await?;
    let not_pinned = || plain_text(StatusCode::NOT_FOUND, "This job pinned no action at that commit.");
    if !is_commit(&sha) {
        return Err(not_pinned());
    }
    // the repositories the job pinned at that commit: the spec's (where their
    // reference points) and those its runner asked for (where they pointed)
    let mut urls: Vec<String> = planned
        .steps
        .iter()
        .filter_map(|s| s.kind.pin())
        .filter(|(_, s, kind)| *kind == PinKind::Action && *s == sha)
        .filter_map(|(r, _, _)| url_of(&state, r))
        .collect();
    let nested = forgust_db::ci_actions::of_build(&state.db, b.id).await.map_err(internal)?;
    urls.extend(nested.into_iter().filter(|p| p.digest == sha).filter_map(|p| p.url));
    let mut repo = None;
    for url in urls {
        if let Some(fetched) = forgust_db::ci_actions::repo(&state.db, &url, &sha).await.map_err(internal)? {
            repo = Some((url, fetched));
            break;
        }
    }
    let (url, mut fetched) = repo.ok_or_else(not_pinned)?;
    loop {
        let key = match copy(&state, &url, &sha, fetched).await {
            Ok(key) => key,
            Err(Failed::Refused(why)) => return Err(plain_text(StatusCode::BAD_GATEWAY, &sentence(&why))),
            Err(Failed::Internal(e)) => return Err(internal(e)),
        };
        match crate::ci::transfers::blob(&state, &key, "application/zstd").await {
            Ok(r) => {
                forgust_db::ci_actions::repo_used(&state.db, &url, &sha).await.map_err(internal)?;
                return Ok(r);
            }
            // the copy the row speaks of is gone from the store: fetch it again, once
            Err(_) if fetched && state.blobs.size(&key).await.map_err(internal)?.is_none() => {
                forgust_db::ci_actions::repo_lost(&state.db, &url, &sha).await.map_err(internal)?;
                fetched = false;
            }
            Err(r) => return Err(r),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_fetch_that_grows_too_large_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("objects/pack")).unwrap();
        std::fs::write(dir.path().join("objects/pack/tmp_pack_1"), vec![0u8; 3000]).unwrap();
        std::fs::write(dir.path().join("HEAD"), b"ref: refs/heads/main\n").unwrap();
        assert_eq!(crate::services::quotas::dir_bytes(dir.path()), 3000 + 21);
        // under the limit: still watching
        let slow = tokio::time::timeout(Duration::from_millis(300), too_big(dir.path(), 10_000)).await;
        assert!(slow.is_err());
        // growing past it while watched
        let d = dir.path().to_owned();
        let grow = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            std::fs::write(d.join("objects/pack/tmp_pack_2"), vec![0u8; 20_000]).unwrap();
        });
        let size = tokio::time::timeout(Duration::from_secs(5), too_big(dir.path(), 10_000)).await.expect("noticed");
        assert!(size > 10_000, "{size}");
        grow.await.unwrap();
    }

    #[test]
    fn refs_that_go_on_the_command_line() {
        for ok in ["v4", "v4.1.2", "main", "release/1.x", "a".repeat(40).as_str()] {
            assert!(valid_ref(ok), "{ok}");
        }
        for bad in ["", "-x", "--upload-pack=x", "a..b", "a b", "a:b", "x^{}", "/x", "x/", "x.lock", "a@{1}", "x\u{7f}"] {
            assert!(!valid_ref(bad), "{bad}");
        }
        assert!(is_commit(&"0a".repeat(20)) && is_commit(&"f".repeat(64)));
        assert!(!is_commit(&"A".repeat(40)) && !is_commit("abc"));
        assert_eq!(sentence("no tag `v9` in https://x/y"), "No tag `v9` in https://x/y.");
    }

    #[test]
    fn own_repositories_by_their_url() {
        let ext = "https://forge.example";
        assert!(matches!(place_in(ext, "https://Forge.Example/g/r"), Ok(Place::Own(p)) if p == "g/r"));
        assert!(matches!(place_in(ext, "https://forge.example.org/g/r"), Ok(Place::Remote(_))));
        // a multi-byte character where the instance's URL ends: another place, no panic
        assert!(matches!(place_in(ext, "https://forge.exampl\u{e9}/g/r"), Ok(Place::Remote(_))));
        assert!(matches!(place_in("https://forge.exampl", "https://forge.exampl\u{e9}/g/r"), Ok(Place::Remote(_))));
        assert!(place_in(ext, "https://x/r?a=1").is_err());
    }

    #[test]
    fn repacked_at_the_root_without_odd_entries() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("raw.tar");
        let mut b = tar::Builder::new(std::fs::File::create(&raw).unwrap());
        let mut add = |path: &str, kind: tar::EntryType, mode: u32, data: &[u8], link: Option<&str>| {
            let mut h = tar::Header::new_ustar();
            h.set_entry_type(kind);
            h.set_mode(mode);
            h.set_size(data.len() as u64);
            match link {
                Some(t) => b.append_link(&mut h, path, t).unwrap(),
                None => b.append_data(&mut h, path, data).unwrap(),
            }
        };
        add("a/", tar::EntryType::Directory, 0o775, b"", None);
        add("a/action.yml", tar::EntryType::Regular, 0o664, b"runs: {using: composite, steps: []}", None);
        add("a/bin/run", tar::EntryType::Regular, 0o4775, b"#!/bin/sh", None);
        add("a/abs", tar::EntryType::Symlink, 0o777, b"", Some("/etc/passwd"));
        add("a/rel", tar::EntryType::Symlink, 0o777, b"", Some("action.yml"));
        add("a/fifo", tar::EntryType::Fifo, 0o644, b"", None);
        b.finish().unwrap();
        drop(b);
        let out = dir.path().join("out.tar.zst");
        repack(std::fs::File::open(&raw).unwrap(), &out).unwrap();
        let mut a = tar::Archive::new(zstd::stream::Decoder::new(std::fs::File::open(&out).unwrap()).unwrap());
        let got: Vec<(String, u32)> = a
            .entries()
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.path().unwrap().display().to_string(), e.header().mode().unwrap()))
            .collect();
        assert_eq!(got, [("action.yml".into(), 0o644), ("bin/run".into(), 0o755), ("rel".into(), 0o777)]);
    }
}
