//! The Smart View's maps. With it on for a project, the server maps each new commit of the
//! default branch and of an open merge request in a job of its own ([`map_commit`], one at a
//! time on the instance): a working copy of the commit, borrowing the repository's objects, read
//! by assay (`crates/forgust-assay`) in a process of its own ([`map_in_process`], the server's
//! binary run as `forgust smart-view-map`), stopped past the configured time and memory. A file
//! of the repository is only read when it is one, never through a link out of it. The merge
//! requests open before it was on have their turn too, a few at a time ([`map_unmapped`]).
//!
//! The server keeps what assay reported, and only the latest map of each: one that is ready
//! takes the place of the older ones of the same branch or merge request, a commit pushed over
//! one still to map has that map given up, and the maps of a merge request that is merged or
//! closed, or of a branch that is no longer the default one, go ([`sweep`]); those of a project
//! go when it turns the Smart View off.

pub use forgust_assay::report;

use std::path::Path;
use std::time::Duration;

use forgust_assay::ENGINE;
use forgust_db::merge_requests::MergeRequest;
use forgust_db::projects::Project;
use forgust_db::smart_view as db;
use report::Report;
use serde_json::json;

use crate::auth::Principal;
use crate::auth::authz::{ProjectAction, require_project};
use crate::config::SmartViewConfig;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// The folders of the working copies, in [`crate::config::Config::smart_view_dir`].
const WORK_PREFIX: &str = "map-";

/// The subcommand of the server's binary that maps a working copy.
pub const SUBCOMMAND: &str = "smart-view-map";

/// How many maps nobody is waiting for are made at a time (those an older engine made, after an
/// upgrade, and those of the merge requests that have none): the commits pushed meanwhile wait
/// for no more than them.
const AT_ONCE: i64 = 5;

/// What an administrator set over the config file's `[smart_view]` (Admin >
/// Smart View), saved whole: when there is none, the file's values hold.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Overrides {
    pub enabled: bool,
    pub timeout_secs: u64,
    pub memory_mb: u64,
}

/// The settings in effect: the administrator's, over the config file's field
/// by field.
pub async fn config(state: &AppState) -> anyhow::Result<SmartViewConfig> {
    Ok(config_of(state, db::instance(&state.db).await?))
}

/// [`config`], with the saved settings already read.
pub fn config_of(state: &AppState, saved: serde_json::Value) -> SmartViewConfig {
    let file = &state.cfg.smart_view;
    over(file, saved).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "the Smart View settings saved in the admin area do not read: the config file's hold");
        file.clone()
    })
}

fn over(file: &SmartViewConfig, saved: serde_json::Value) -> anyhow::Result<SmartViewConfig> {
    let serde_json::Value::Object(saved) = saved else { anyhow::bail!("not an object") };
    let serde_json::Value::Object(mut merged) = serde_json::to_value(file)? else { unreachable!("a struct") };
    merged.extend(saved);
    Ok(serde_json::from_value(merged.into())?)
}

/// Whether the Smart View is on for the project, and on the instance.
pub async fn is_on(state: &AppState, project_id: i64) -> ApiResult<bool> {
    if !db::get(&state.db, project_id).await?.is_some_and(|s| s.enabled) {
        return Ok(false);
    }
    Ok(config(state).await.map_err(ApiError::Internal)?.enabled)
}

/// Turn the Smart View on for a project (its default branch is mapped, then its open merge
/// requests) or off (its maps go, those still to make too).
pub async fn configure(state: &AppState, principal: &Principal, project: &Project, enabled: bool) -> ApiResult<()> {
    require_project(state, principal, ProjectAction::Admin, project).await?;
    crate::auth::authz::writable(project)?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    let before = db::get(&state.db, project.id).await?;
    let was_on = before.as_ref().is_some_and(|s| s.enabled);
    if enabled {
        if !config(state).await.map_err(ApiError::Internal)?.enabled {
            return Err(ApiError::conflict("the Smart View is turned off on this instance"));
        }
        db::set(&state.db, project.id, true, Some(user.id)).await?;
        map_default_branch(state, project).await;
        if let Err(e) = map_unmapped(state, Some(project.id), AT_ONCE).await {
            tracing::info!(project_id = project.id, error = %format!("{e:#}"), "the open merge requests not mapped now: the sweep will");
        }
    } else {
        db::set(&state.db, project.id, false, None).await?;
        db::drop_history(&state.db, project.id).await?;
        db::drop_project(&state.db, project.id).await?;
    }
    if enabled != was_on {
        let action = if enabled { "smart_view_enabled" } else { "smart_view_disabled" };
        super::audit(state, principal, action, Some(("project", project.id)), json!({}), None).await;
        told(state, project.id);
    }
    Ok(())
}

/// The project's open pages hear that its map changed, and read it again: one shown before a
/// commit started being mapped would otherwise wait for a reload. While one is being mapped
/// they also ask every few seconds, so a run settled by the sweep reaches them too.
fn told(state: &AppState, project_id: i64) {
    state.events.publish(crate::events::Event::SmartView { project_id });
}

/// Map `sha`, the head of the default branch (`mr` None) or of a merge
/// request, unless it is mapped or being mapped already. The maps of the other
/// commits of the same still to make are given up.
async fn start(state: &AppState, project: &Project, mr: Option<&MergeRequest>, git_ref: &str, sha: &str) -> ApiResult<()> {
    if !db::get(&state.db, project.id).await?.is_some_and(|s| s.enabled) {
        return Ok(());
    }
    if project.archived() || mr.is_some_and(|m| m.state != "opened") {
        return Ok(());
    }
    if !config(state).await.map_err(ApiError::Internal)?.enabled {
        return Ok(());
    }
    let mr_id = mr.map(|m| m.id);
    // only the head is worth a map: a push handled after a newer one starts nothing, and gives
    // up nothing (a branch not found here is taken at its word)
    let head = state.storage.resolve(project.id, &format!("refs/heads/{git_ref}")).await.ok().flatten();
    if head.is_some_and(|h| h != sha) {
        return Ok(());
    }
    // the push and the merge request's opening may both get here: one map
    let mut tx = state.db.begin().await?;
    let claimed = db::claim(&mut tx, project.id, mr_id, git_ref, sha).await?;
    if let Some(map) = claimed {
        state.jobs.enqueue(&mut tx, crate::jobs::MapCommit { map }.request()).await.map_err(ApiError::Internal)?;
    }
    // the head is mapped or being mapped (now, or already: a branch pushed back to a commit it
    // was at): the maps of the commits it left would only put an older map over its own
    db::drop_pending_but(&mut *tx, project.id, mr_id, sha).await?;
    tx.commit().await?;
    if claimed.is_some() {
        told(state, project.id);
    }
    Ok(())
}

/// The default branch moved: map its new head.
pub async fn on_default_branch_push(state: &AppState, project: &Project, sha: &str) {
    let Some(branch) = &project.default_branch else { return };
    if let Err(e) = start(state, project, None, branch, sha).await {
        tracing::info!(project_id = project.id, error = ?e, "the default branch's new head not mapped");
    }
}

/// A merge request's head moved (or it opened): map it.
pub async fn on_merge_request_head(state: &AppState, project: &Project, mr: &MergeRequest, sha: &str) {
    if let Err(e) = start(state, project, Some(mr), &mr.source_branch, sha).await {
        tracing::info!(project_id = project.id, mr = mr.iid, error = ?e, "the merge request's head not mapped");
    }
}

/// Where a merge request's branch left its target, as its diff takes it: what its head's
/// contracts are compared with. None when that cannot be told (its target gone): its map is made
/// all the same.
async fn merge_base(state: &AppState, project: &Project, mr: &MergeRequest, head: &str) -> Option<String> {
    let found: anyhow::Result<Option<String>> = async {
        let Some(target) = state.storage.resolve(project.id, &format!("refs/heads/{}", mr.target_branch)).await? else { return Ok(None) };
        Ok(state.storage.merge_base(project.id, &target, head).await?)
    }
    .await;
    found.unwrap_or_else(|e| {
        tracing::info!(project_id = project.id, mr = mr.iid, error = %format!("{e:#}"), "the merge request's base not found: its contracts are not compared");
        None
    })
}

/// Map the default branch as it is now (the Smart View was just turned on).
async fn map_default_branch(state: &AppState, project: &Project) {
    let Some(branch) = &project.default_branch else { return };
    match state.storage.resolve(project.id, &format!("refs/heads/{branch}")).await {
        Ok(Some(sha)) => on_default_branch_push(state, project, &sha).await,
        Ok(None) => {}
        Err(e) => tracing::info!(project_id = project.id, error = %e, "the default branch not mapped: its head is not read"),
    }
}

/// Map the open merge requests no map was asked for, of `project` alone when told: those opened
/// before the Smart View was on, or reopened. `at_once` commits at most wait for a map then, the
/// other merge requests are for the next sweeps.
async fn map_unmapped(state: &AppState, project: Option<i64>, at_once: i64) -> anyhow::Result<()> {
    for (id, last) in db::unmapped(&state.db, project, at_once).await? {
        let Some(mr) = forgust_db::merge_requests::find_by_id(&state.db, id).await? else { continue };
        let Some(project) = forgust_db::projects::find(&state.db, mr.project_id).await? else { continue };
        // its branch's head, or its last version's once the branch is gone
        let head = state.storage.resolve(project.id, &format!("refs/heads/{}", mr.source_branch)).await.ok().flatten();
        on_merge_request_head(state, &project, &mr, &head.unwrap_or(last)).await;
    }
    Ok(())
}

/// Every minute: forget the maps nothing shows any more, mark failed those whose job never ended
/// (the server stopped under it, then under its retry), and have a few made that are missing:
/// those an older engine made, which stay shown until then, and those of the open merge requests
/// with none.
pub async fn sweep(state: &AppState) -> anyhow::Result<()> {
    db::drop_outdated(&state.db).await?;
    let cfg = config(state).await?;
    // timed from when its job began: its working copy, then its own time, twice at most
    for id in db::stale(&state.db, 2.0 * cfg.timeout_secs as f64 + 900.0).await? {
        tracing::warn!(map = id, "a Smart View map never finished; given up");
        settle_failed(state, id, "its job never finished").await?;
    }
    if cfg.enabled {
        let mut conn = state.db.acquire().await?;
        let outdated = db::outdated(&mut *conn, ENGINE, AT_ONCE).await?;
        for &map in &outdated {
            state.jobs.enqueue(&mut conn, crate::jobs::MapCommit { map }.request()).await?;
        }
        drop(conn);
        map_unmapped(state, None, AT_ONCE - outdated.len() as i64).await?;
    }
    Ok(())
}

async fn settle_failed(state: &AppState, id: i64, why: &str) -> anyhow::Result<()> {
    let mut tx = state.db.begin().await?;
    db::fail(&mut tx, id, &super::ai_review::clip(why, 500)).await?;
    tx.commit().await?;
    Ok(())
}

/// What the map of a commit reads besides the map: for a merge request's head, what it changes
/// to the contracts since its base; for the default branch, what its commits changed to the map,
/// after the last one read (`since`) when there is one.
enum Reads {
    Map { base: Option<String> },
    History { since: Option<String> },
}

/// The job of `map`, a commit taken to map: its working copy read by assay in a process of its
/// own, and what it reported kept. Nothing when the map went since (a newer commit, the Smart
/// View turned off) or was made already, by this engine; one that cannot be made is the map's
/// error, and one an older engine made stays then.
pub async fn map_commit(state: &AppState, map: i64) -> anyhow::Result<()> {
    let Some(row) = db::start(&state.db, map, ENGINE).await? else { return Ok(()) };
    let Some(project) = forgust_db::projects::find(&state.db, row.project_id).await? else { return Ok(()) };
    let mut older = None;
    let reads = match row.merge_request_id {
        None => match db::history(&state.db, project.id).await?.filter(|h| h.git_ref == row.git_ref) {
            Some(h) if h.engine == ENGINE => Reads::History { since: Some(h.head) },
            // one an older engine read is read again whole: its blocks are not this one's
            found => {
                older = found.map(|h| h.head);
                Reads::History { since: None }
            }
        },
        Some(id) => {
            let mr = forgust_db::merge_requests::find_by_id(&state.db, id).await?;
            Reads::Map {
                base: match &mr {
                    Some(mr) => merge_base(state, &project, mr, &row.sha).await,
                    None => None,
                },
            }
        }
    };
    let cfg = config(state).await?;
    let mut made = make(state, &project, &row.sha, &reads, &cfg).await;
    // too long to read again whole, it may be: then from where the older engine left it, its
    // chapters before kept as it read them; this engine does not try again (a repository too long
    // to read would wait out the time limit on each push, the instance's other maps behind it)
    if let (Err(e), Some(since)) = (&made, older) {
        tracing::info!(project_id = project.id, commit = %row.sha, error = %format!("{e:#}"), "the history not read again whole");
        made = make(state, &project, &row.sha, &Reads::History { since: Some(since) }, &cfg).await;
    }
    let mut rep = match made {
        Ok(rep) => rep,
        Err(e) => {
            tracing::info!(project_id = project.id, commit = %row.sha, error = %format!("{e:#}"), "a commit not mapped");
            settle_failed(state, row.id, &format!("{e:#}")).await?;
            told(state, project.id);
            return Ok(());
        }
    };
    // the history is kept apart from the map, and only the default branch's
    let history = rep.history.take().filter(|_| row.merge_request_id.is_none());
    let mut tx = state.db.begin().await?;
    // turned off or given up while it was mapped: nothing is kept, the history neither
    let kept = db::ready(&mut tx, row.id, &serde_json::to_value(&rep)?, ENGINE).await?;
    if let Some(h) = history.filter(|_| kept) {
        let kept = keep_history(&mut tx, project.id, &row.git_ref, &rep.commit, h).await?;
        if !kept {
            tracing::info!(project_id = project.id, commit = %rep.commit, "a map's history not kept: another one was, read from a later commit");
        }
    }
    tx.commit().await?;
    told(state, project.id);
    Ok(())
}

/// The working copy of `sha`, read by assay in a process of its own: its report. What it could
/// not read beside the map is logged.
async fn make(state: &AppState, project: &Project, sha: &str, reads: &Reads, cfg: &SmartViewConfig) -> anyhow::Result<Report> {
    let dir = state.cfg.smart_view_dir();
    tokio::fs::create_dir_all(&dir).await?;
    // one map at a time on the instance: what is there was left by a server stopped under it
    let mut left = tokio::fs::read_dir(&dir).await?;
    while let Some(e) = left.next_entry().await? {
        if e.file_name().to_string_lossy().starts_with(WORK_PREFIX) {
            let _ = tokio::fs::remove_dir_all(e.path()).await;
        }
    }
    let tmp = tempfile::Builder::new().prefix(WORK_PREFIX).tempdir_in(&dir)?;
    let work = tmp.path().join("repo");
    state.storage.work_copy(project.id, sha, &work).await.map_err(|e| anyhow::anyhow!("its working copy could not be made: {e}"))?;
    let program = match &state.cfg.server.hooks_exe {
        Some(p) => p.clone(),
        // the running binary itself, even once an upgrade replaced its file before a restart:
        // the same version as the server
        None if cfg!(target_os = "linux") => "/proc/self/exe".into(),
        None => std::env::current_exe()?,
    };
    let mut cmd = tokio::process::Command::new(program);
    // the block of the repository's top folder takes the project's name, not the folder's
    cmd.arg(SUBCOMMAND).arg(&work).arg("--name").arg(&project.path);
    match reads {
        Reads::History { since } => {
            cmd.arg("--history");
            if let Some(since) = since {
                cmd.arg("--since").arg(since);
            }
        }
        Reads::Map { base: Some(base) } => {
            cmd.arg("--base").arg(base);
        }
        Reads::Map { base: None } => {}
    }
    let out = run_limited(cmd, &state.cfg.storage.git_bin, Duration::from_secs(cfg.timeout_secs), cfg.memory_mb).await;
    // the working copy goes off the runtime's threads: a large one is many files to remove
    let _ = tokio::task::spawn_blocking(move || tmp.close()).await;
    let out = out?;
    let rep: Report = serde_json::from_slice(&out.stdout).map_err(|e| anyhow::anyhow!("assay's report is unreadable: {e}"))?;
    for w in String::from_utf8_lossy(&out.stderr).lines().filter(|l| !l.trim().is_empty()) {
        tracing::info!(project_id = project.id, commit = %sha, "smart view: {w}");
    }
    anyhow::ensure!(rep.version == report::VERSION && rep.commit == sha, "assay mapped another commit");
    anyhow::ensure!(rep.map.is_some() || rep.error.is_some(), "assay made no map");
    Ok(rep)
}

/// What a process that ended well wrote.
#[derive(Debug)]
struct Output {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Run `cmd`, the server's binary mapping a working copy, in a process group of its own: with
/// none of the server's environment (its secrets), at most `memory_mb` of memory, and stopped
/// with all it started past `timeout`, or as soon as its report is too large. assay runs
/// `git` from the PATH: the server's own, `git_bin`, is found first. Err: why it did not end
/// well, as a sentence.
async fn run_limited(mut cmd: tokio::process::Command, git_bin: &Path, timeout: Duration, memory_mb: u64) -> anyhow::Result<Output> {
    use tokio::io::AsyncReadExt as _;
    let mut path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
    if let Some(dir) = git_bin.parent().filter(|d| !d.as_os_str().is_empty()) {
        let mut first = dir.as_os_str().to_owned();
        first.push(":");
        first.push(&path);
        path = first;
    }
    cmd.env_clear()
        .env("PATH", path)
        .env("HOME", "/nonexistent")
        .env("LC_ALL", "C.UTF-8")
        // the git that assay runs reads no config but the working copy's
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let bytes = memory_mb.saturating_mul(1 << 20);
    // SAFETY: between fork and exec, one async-signal-safe call on a value prepared before
    unsafe {
        cmd.pre_exec(move || {
            // the heap and the anonymous mappings: what assay allocates, not the files git maps
            let limit = libc::rlimit { rlim_cur: bytes as libc::rlim_t, rlim_max: bytes as libc::rlim_t };
            if libc::setrlimit(libc::RLIMIT_DATA, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    let group = child.id().and_then(|id| i32::try_from(id).ok());
    let (mut out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let kill = || {
        if let Some(g) = group {
            // SAFETY: a signal to the process group the child leads
            unsafe { libc::kill(-g, libc::SIGKILL) };
        }
    };
    let run = async {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let read_out = async {
            // one byte past the limit is enough to know it is past it: then no need to wait
            if (&mut out).take(report::MAX_BYTES as u64 + 1).read_to_end(&mut stdout).await? > report::MAX_BYTES {
                kill();
            }
            std::io::Result::Ok(())
        };
        let read_err = async {
            (&mut err).take(64 << 10).read_to_end(&mut stderr).await?;
            // the rest is not kept, but read: a process that cannot write waits
            tokio::io::copy(&mut err, &mut tokio::io::sink()).await?;
            std::io::Result::Ok(())
        };
        let (o, e) = tokio::join!(read_out, read_err);
        o?;
        e?;
        let status = child.wait().await?;
        anyhow::Ok((status, stdout, stderr))
    };
    let (status, stdout, stderr) = match tokio::time::timeout(timeout, run).await {
        Ok(r) => r?,
        Err(_) => {
            kill();
            anyhow::bail!("it took more than {} to map", minutes(timeout));
        }
    };
    anyhow::ensure!(stdout.len() <= report::MAX_BYTES, "assay's report is larger than {} MiB", report::MAX_BYTES >> 20);
    if status.success() {
        return Ok(Output { stdout, stderr });
    }
    let said = String::from_utf8_lossy(&stderr);
    let last = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_owned();
    if said.contains("memory allocation") {
        anyhow::bail!("it took more than {memory_mb} MiB of memory to map");
    }
    if said.contains("has overflowed its stack") {
        anyhow::bail!("a file of the repository is nested too deep to read");
    }
    match status.code() {
        Some(_) if !last.is_empty() => anyhow::bail!("{}", last.trim_start_matches("Error: ")),
        Some(code) => anyhow::bail!("assay stopped (exit code {code})"),
        None => anyhow::bail!("assay stopped ({status})"),
    }
}

fn minutes(d: Duration) -> String {
    match d.as_secs() {
        s if s >= 60 && s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

/// `forgust smart-view-map`: map the working copy at `dir` and write the report on stdout, what
/// could not be read besides the map on stderr. Run by [`map_commit`] in a process of its own.
pub fn map_in_process(dir: &Path, name: String, history: bool, since: Option<String>, base: Option<String>) -> anyhow::Result<()> {
    use std::io::Write as _;
    let opts = forgust_assay::Options { name: Some(name), ..Default::default() };
    let asked = report::Asked { history: history.then(|| forgust_assay::HistoryOptions { since, ..Default::default() }), base };
    let (rep, warnings) = report::report_asked(dir, &opts, &asked)?;
    for w in warnings {
        eprintln!("{w}");
    }
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, &rep)?;
    out.flush()?;
    Ok(())
}

/// What assay read of the default branch's history, kept: after the chapters kept
/// when it read on from the last commit kept, else in their place.
async fn keep_history(
    tx: &mut sqlx::PgConnection,
    project_id: i64,
    git_ref: &str,
    head: &str,
    h: forgust_assay::History,
) -> anyhow::Result<bool> {
    let chapters = h
        .chapters
        .into_iter()
        .map(|c| {
            Ok(db::NewChapter {
                changes: serde_json::to_string(&c.changes)?,
                sha: c.commit,
                merge_sha: c.merge,
                author_name: c.author,
                author_email: c.email,
                at: c.at,
                title: c.title,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let start = h.start.as_ref().map(|s| (s.commit.as_str(), s.at));
    let read = db::ReadHistory { git_ref, head, since: h.since.as_deref(), start, chapters: &chapters, engine: ENGINE };
    Ok(db::keep_history(tx, project_id, read).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_admin_settings_go_over_the_file() {
        let file = SmartViewConfig::default();
        // saved before the server mapped by itself: an image and tags, which mean nothing now
        let saved = json!({ "enabled": false, "image": "registry.local/assay:1", "tags": ["maps"], "timeout_secs": 120 });
        let c = over(&file, saved).unwrap();
        assert!(!c.enabled);
        assert_eq!((c.timeout_secs, c.memory_mb), (120, file.memory_mb));
    }

    #[tokio::test]
    async fn a_process_past_its_limits_is_stopped() {
        let sh = |script: &str| {
            let mut c = tokio::process::Command::new("sh");
            c.args(["-c", script]);
            c
        };
        let git = Path::new("git");
        let ok = run_limited(sh("echo '{}'; echo 'a warning' >&2"), git, Duration::from_secs(10), 512).await.unwrap();
        assert_eq!((ok.stdout.as_slice(), ok.stderr.as_slice()), (b"{}\n".as_slice(), b"a warning\n".as_slice()));
        // what it started goes with it
        let started = std::time::Instant::now();
        let e = run_limited(sh("sleep 30 & sleep 30"), git, Duration::from_millis(300), 512).await.unwrap_err();
        assert_eq!(e.to_string(), "it took more than 0 s to map");
        assert!(started.elapsed() < Duration::from_secs(5));
        let e = run_limited(sh("echo 'Error: assay.toml: could not be read' >&2; exit 1"), git, Duration::from_secs(10), 512)
            .await
            .unwrap_err();
        assert_eq!(e.to_string(), "assay.toml: could not be read");
        // none of the server's environment
        // SAFETY: a test of its own process, before any thread reads it
        unsafe { std::env::set_var("FORGUST_TEST_SECRET", "s3cret") };
        let env = run_limited(sh("env"), git, Duration::from_secs(10), 512).await.unwrap();
        assert!(!String::from_utf8_lossy(&env.stdout).contains("s3cret"));
        // memory: a shell asked for more than it may have, and the same with room
        let big = "x=$(head -c 200000000 /dev/zero | tr '\\0' a); echo ${#x}";
        let e = run_limited(sh(big), git, Duration::from_secs(30), 64).await;
        assert!(e.is_err(), "{:?}", e.map(|o| o.stdout));
        let ok = run_limited(sh(big), git, Duration::from_secs(30), 4096).await.unwrap();
        assert_eq!(ok.stdout, b"200000000\n");
        // a report too large is stopped at once, not at the time limit
        let started = std::time::Instant::now();
        let e = run_limited(sh("head -c 20000000 /dev/zero; sleep 30"), git, Duration::from_secs(20), 512).await.unwrap_err();
        assert_eq!(e.to_string(), "assay's report is larger than 16 MiB");
        assert!(started.elapsed() < Duration::from_secs(5));
        // many warnings are cut, and the report still read
        let ok = run_limited(sh("head -c 1000000 /dev/zero >&2; echo '{}'"), git, Duration::from_secs(10), 512).await.unwrap();
        assert_eq!((ok.stdout.as_slice(), ok.stderr.len()), (b"{}\n".as_slice(), 64 << 10));
        // the server's git is assay's
        let env = run_limited(sh("echo $PATH"), Path::new("/opt/git/bin/git"), Duration::from_secs(10), 512).await.unwrap();
        assert!(String::from_utf8_lossy(&env.stdout).starts_with("/opt/git/bin:"));
    }
}
