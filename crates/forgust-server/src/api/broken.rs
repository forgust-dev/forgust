//! The parts of a project that are broken now: the blocks of the Smart View whose tests failed, or
//! whose own job did, at its last run. One rule (`broken_by`) for every page that says so: the
//! Smart View, a pipeline, a folder, Home. A job that runs for several blocks does not tell, by its
//! failure alone, which of them is at fault.

use std::collections::{BTreeSet, HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, State};
use chrono::{DateTime, Duration, Utc};
use forgust_db::ci::{self as cidb, JobFailure, LastJob};
use forgust_db::people::{self as pdb, UserBrief};
use forgust_db::projects::{self as projects_db, Project, ProjectState};
use forgust_db::smart_view as db;
use futures::{StreamExt, stream};
use serde::Serialize;
use utoipa::ToSchema;

use super::project_for;
use super::repo::readable;
use super::smart_view::{MapBlock, ShownMap, kept_if_on, kept_or_default, known_by, light};
use crate::auth::authz::ProjectAction;
use crate::auth::{Principal, SignedIn, Viewer};
use crate::ci::workflows;
use crate::error::{ApiError, ApiResult};
use crate::services::smart_view as svc;
use crate::state::AppState;

/// The blocks told, at most: of a pipeline that breaks them all, the first ones; on the map, which
/// marks each, as many as one may draw.
const OF_PIPELINE: usize = 10;
const ON_MAP: usize = 100;
/// The failing tests a block names.
const FIRST_TESTS: usize = 3;
/// A test report is read within moments of its job's end: one still to read past this is not
/// waited for.
const READING: Duration = Duration::minutes(10);
/// Who a block's question may go to: the first of those who know it that can be asked.
const ASKED: usize = 5;
/// Home: how lately a part must have broken to be told there, over how many projects, and how many
/// parts.
const LATELY: Duration = Duration::days(7);
const HOME_PROJECTS: i64 = 10;
const HOME_BLOCKS: usize = 5;
const PROJECTS_AT_ONCE: usize = 4;

/// The blocks of the Smart View that are broken now.
#[derive(Serialize, ToSchema, Default)]
pub struct BrokenBlocks {
    /// The last one to break first: a pipeline's ten at most, the map's a hundred.
    pub blocks: Vec<BrokenBlock>,
    /// How many more than listed.
    pub more: usize,
}

/// A block that is broken: the last run of a job failed, with tests of the block failing, or
/// running for this block alone.
#[derive(Serialize, ToSchema)]
pub struct BrokenBlock {
    pub block: MapBlock,
    /// The job that says so, and its pipeline.
    pub job_id: i64,
    pub job: String,
    pub pipeline_iid: i64,
    /// When it ended.
    pub at: Option<DateTime<Utc>>,
    /// How many of the block's tests fail (one that two jobs run counts once): 0 when the job failed
    /// otherwise, or gives no test report.
    pub tests: i64,
    /// The first of them, by name: three at most.
    pub first: Vec<String>,
    /// Who to ask: its first owner, reviewer or committer who can be. None when that is the viewer,
    /// or nobody.
    pub ask: Option<UserBrief>,
}

/// A part you know that is broken now.
#[derive(Serialize, ToSchema)]
pub struct YourBrokenBlock {
    pub project_path: String,
    pub broken: BrokenBlock,
}

/// A block found broken, with the job that tells it.
struct Broke<'a> {
    block: &'a MapBlock,
    job: &'a LastJob,
    tests: i64,
    first: Vec<String>,
}

/// A block's files with failing tests (the most a job has in each), and the jobs that have some, by
/// their place among those read.
#[derive(Default)]
struct Failing<'a> {
    files: HashMap<&'a str, i64>,
    jobs: BTreeSet<usize>,
}

/// The first `most` of them, each once.
fn each_once<T: PartialEq>(all: impl Iterator<Item = T>, most: usize) -> Vec<T> {
    let mut out = Vec::new();
    for x in all {
        if out.len() == most {
            break;
        }
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

/// The first failing tests a block names.
fn first<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
    each_once(names.filter(|n| !n.is_empty()).cloned(), FIRST_TESTS)
}

/// The blocks these failed jobs break, by why they failed (`why`) and the files holding their
/// failing tests: a block is broken when tests in its files fail, or when a job that runs for it
/// alone fails by its own script and no test tells of another block. A job of several blocks with no
/// such test says nothing of any of them, as does one whose report is still to be read. The first
/// jobs' first, then those with the most tests failing.
fn broken_by<'a>(
    shown: &'a ShownMap,
    jobs: &'a [LastJob],
    why: &[JobFailure],
    files: &[(i64, String, i64)],
    now: DateTime<Utc>,
) -> Vec<Broke<'a>> {
    let why: HashMap<i64, &JobFailure> = why.iter().map(|r| (r.build_id, r)).collect();
    let place: HashMap<i64, usize> = jobs.iter().enumerate().map(|(at, j)| (j.id, at)).collect();
    let mut failing: HashMap<&str, Failing> = HashMap::new();
    for (build, path, n) in files {
        let (Some(b), Some(at)) = (shown.block_of(path), place.get(build)) else { continue };
        let its = failing.entry(&b.id).or_default();
        its.jobs.insert(*at);
        let most = its.files.entry(path).or_default();
        *most = (*most).max(*n);
    }
    let told: HashSet<usize> = failing.values().flat_map(|f| f.jobs.iter().copied()).collect();
    // the first job that says each block broken by itself: not when it stopped for something else
    // than its script, nor when its tests tell of a block, or may in a moment; and the failing tests
    // each job names in a block's files
    let mut alone: HashMap<&str, usize> = HashMap::new();
    let mut named: HashMap<(usize, &str), Vec<&String>> = HashMap::new();
    for (at, j) in jobs.iter().enumerate() {
        let Some(why) = why.get(&j.id) else { continue };
        let reading = why.unread && j.finished_at.is_none_or(|at| now - at < READING);
        if why.by_its_script
            && !reading
            && !told.contains(&at)
            && let Some(b) = shown.alone(j)
        {
            alone.entry(&b.id).or_insert(at);
        }
        for (name, path) in why.names.iter().zip(&why.paths) {
            if let Some(b) = path.as_deref().and_then(|p| shown.block_of(p)) {
                named.entry((at, &b.id)).or_default().push(name);
            }
        }
    }
    let mut out: Vec<(usize, Broke<'a>)> = Vec::new();
    for b in &shown.map.blocks {
        let id = b.id.as_str();
        if let Some(Failing { files, jobs: its }) = failing.get(id) {
            let Some(at) = its.first().copied() else { continue };
            let names = its.iter().filter_map(|at| named.get(&(*at, id))).flatten().copied();
            out.push((at, Broke { block: b, job: &jobs[at], tests: files.values().sum(), first: first(names) }));
        } else if let Some(at) = alone.get(id).copied() {
            let why = why[&jobs[at].id];
            out.push((at, Broke { block: b, job: &jobs[at], tests: why.failed, first: first(why.names.iter()) }));
        }
    }
    out.sort_by_key(|(at, b)| (*at, std::cmp::Reverse(b.tests)));
    out.into_iter().map(|(_, b)| b).collect()
}

/// The blocks these failed jobs break.
async fn read<'a>(state: &AppState, shown: &'a ShownMap, jobs: &'a [LastJob]) -> ApiResult<Vec<Broke<'a>>> {
    if jobs.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = jobs.iter().map(|j| j.id).collect();
    let (why, files) = tokio::try_join!(cidb::job_failures(&state.db, &ids), cidb::failed_files(&state.db, &ids))?;
    Ok(broken_by(shown, jobs, &why, &files, Utc::now()))
}

/// The jobs that fail on a branch (or a tag) at this commit, `taken` then: the last run of each did,
/// and those allowed to are left out.
async fn failing_at(state: &AppState, p: &Project, sha: &str, branch: &str, taken: DateTime<Utc>) -> ApiResult<Vec<LastJob>> {
    let mut jobs = cidb::last_jobs(&state.db, p.id, sha, branch, taken).await?;
    jobs.retain(|j| j.status == "failed" && !j.allow_failure);
    // one that last ran for an earlier commit tells nothing once its workflow has it no more (gone,
    // or under another name)
    if jobs.iter().any(|j| j.sha != sha) {
        let defined = workflows::defined(state, p.id, sha).await.map_err(ApiError::Internal)?;
        let still = |j: &LastJob| defined.get(&j.workflow_file).is_some_and(|keys| keys.as_ref().is_none_or(|k| k.contains(&j.key)));
        jobs.retain(|j| j.sha == sha || still(j));
    }
    Ok(jobs)
}

/// The jobs that fail on the default branch now: at the last commit taken to map (the map shown may
/// be of an earlier one), or at a later one that only its pipelines had (the Smart View off on the
/// instance for a while).
async fn failed_now(state: &AppState, p: &Project) -> ApiResult<Vec<LastJob>> {
    let Some(head) = db::latest(&state.db, p.id, None).await? else { return Ok(Vec::new()) };
    let newest = cidb::newest_commit(&state.db, p.id, &head.git_ref, false).await?;
    let (sha, taken) = newest.filter(|(_, at)| *at > head.created_at).unwrap_or((head.sha, head.created_at));
    failing_at(state, p, &sha, &head.git_ref, taken).await
}

/// How these projects are doing, beside them in a list and on their Overview: their open merge
/// requests, and their default branch's CI. It fails while one of its jobs failed at its last run
/// there, as the Smart View says a part is broken, though a newer pipeline passed without running it
/// (another workflow's, or its files did not change): the newest pipeline where one did is told.
/// Else its newest commit's pipelines say it together, one per workflow: one still running is
/// told, not a newer one that passed.
pub(crate) async fn project_states(state: &AppState, projects: &[&Project]) -> ApiResult<Vec<ProjectState>> {
    let ids: Vec<i64> = projects.iter().map(|p| p.id).collect();
    let (open, newest, may) = tokio::try_join!(
        projects_db::open_merge_requests(&state.db, &ids),
        cidb::branch_pipelines(&state.db, &ids),
        cidb::may_fail_on_default_branch(&state.db, &ids)
    )?;
    let mut states: Vec<ProjectState> = open
        .into_iter()
        .map(|(id, open)| {
            let told = cidb::told(newest.iter().filter(|p| p.project_id == id).map(|p| (p, p.id, p.status.as_str())));
            ProjectState {
                project_id: id,
                open_merge_requests: open,
                pipeline_iid: told.map(|(p, _)| p.iid),
                pipeline_status: told.map(|(_, status)| status.to_string()),
                pipeline_ref: told.map(|(p, _)| p.git_ref.clone()),
                pipeline_created_at: told.map(|(p, _)| p.created_at),
            }
        })
        .collect();
    let may: Vec<&Project> = projects.iter().copied().filter(|p| may.contains(&p.id)).collect();
    let reads: Vec<_> = may.iter().map(|p| failing_now(state, p)).collect();
    let found: Vec<_> = stream::iter(reads).buffered(PROJECTS_AT_ONCE).collect().await;
    for (p, found) in may.iter().zip(found) {
        if let Some((branch, job)) = found.unwrap_or_else(|e| unread(p, e))
            && let Some(s) = states.iter_mut().find(|s| s.project_id == p.id)
        {
            s.pipeline_iid = Some(job.pipeline_iid);
            s.pipeline_status = Some("failed".into());
            s.pipeline_ref = Some(branch);
            s.pipeline_created_at = Some(job.pipeline_created_at);
        }
    }
    Ok(states)
}

/// Whether [`project_states`] tells a project's default branch as failed: asked on each of its
/// pages, so its jobs are read only when its newest pipelines do not say it already.
pub(crate) async fn default_branch_fails(state: &AppState, p: &Project) -> ApiResult<bool> {
    let newest = cidb::branch_pipelines(&state.db, &[p.id]).await?;
    if cidb::told(newest.iter().map(|p| ((), p.id, p.status.as_str()))).is_some_and(|(_, status)| status == "failed") {
        return Ok(true);
    }
    if cidb::may_fail_on_default_branch(&state.db, &[p.id]).await?.is_empty() {
        return Ok(false);
    }
    Ok(failing_now(state, p).await.unwrap_or_else(|e| unread(p, e)).is_some())
}

/// A project whose failing jobs cannot be read is as its newest commit's pipelines say.
fn unread(p: &Project, e: ApiError) -> Option<(String, LastJob)> {
    if let ApiError::Internal(e) = e {
        tracing::warn!(project = p.id, error = %format!("{e:#}"), "what fails on its default branch could not be read");
    }
    None
}

/// The default branch and the newest of its jobs that fail now, when one does.
async fn failing_now(state: &AppState, p: &Project) -> ApiResult<Option<(String, LastJob)>> {
    let branch = p.default_branch.as_deref().unwrap_or("main");
    let Some((sha, _)) = cidb::newest_commit(&state.db, p.id, branch, false).await? else { return Ok(None) };
    let jobs = failing_at(state, p, &sha, branch, Utc::now()).await?;
    Ok(jobs.into_iter().next().map(|j| (branch.to_string(), j)))
}

/// The jobs of a pipeline that failed and still fail: the last run of each on its branch (or its tag)
/// is this one, or another for the same commit that failed too.
async fn failed_there(state: &AppState, p: &Project, pl: &cidb::Pipeline) -> ApiResult<Vec<LastJob>> {
    let mut jobs = cidb::failed_jobs(&state.db, &[pl.id]).await?;
    if jobs.is_empty() {
        return Ok(jobs);
    }
    let Some((newest, _)) = cidb::newest_commit(&state.db, p.id, &pl.git_ref, pl.tag).await? else { return Ok(Vec::new()) };
    let last = failing_at(state, p, &newest, &pl.git_ref, Utc::now()).await?;
    let same = |a: &LastJob, b: &LastJob| a.workflow_file == b.workflow_file && a.key == b.key && a.name == b.name;
    jobs.retain(|j| last.iter().any(|l| l.id == j.id || (l.sha == pl.sha && same(l, j))));
    Ok(jobs)
}

/// Who to ask about each of these blocks: the first of those who know it that can be, active and
/// Reporter here or up. Nobody when that is who asks (`me`).
async fn asks(state: &AppState, p: &Project, me: Option<i64>, blocks: &[&MapBlock]) -> ApiResult<Vec<Option<UserBrief>>> {
    let names: Vec<Vec<String>> = blocks.iter().map(|b| each_once(known_by(b).map(str::to_lowercase), ASKED)).collect();
    let mut users = pdb::by_usernames(&state.db, &names.concat()).await?;
    // who cannot see the project, or only as a guest, is not asked about its code
    let ids: Vec<i64> = users.iter().map(|u| u.id).collect();
    let may = forgust_db::authz::at_least(&state.db, p.id, &ids, forgust_db::access::REPORTER).await?;
    users.retain(|u| Some(u.id) == me || may.contains(&u.id));
    let users: HashMap<String, UserBrief> = users.into_iter().map(|u| (u.username.to_lowercase(), u)).collect();
    Ok(names.iter().map(|names| names.iter().find_map(|n| users.get(n)).filter(|u| Some(u.id) != me).cloned()).collect())
}

/// The answer of a page: the first `most`, with who to ask.
async fn answer(state: &AppState, v: &Principal, p: &Project, mut list: Vec<Broke<'_>>, most: usize) -> ApiResult<BrokenBlocks> {
    let more = list.len().saturating_sub(most);
    list.truncate(most);
    let blocks: Vec<&MapBlock> = list.iter().map(|b| b.block).collect();
    let asks = asks(state, p, v.direct_user().map(|u| u.id), &blocks).await?;
    Ok(BrokenBlocks { blocks: list.into_iter().zip(asks).map(|(b, ask)| told(b, ask)).collect(), more })
}

fn told(b: Broke<'_>, ask: Option<UserBrief>) -> BrokenBlock {
    BrokenBlock {
        block: b.block.clone(),
        job_id: b.job.id,
        job: b.job.name.clone(),
        pipeline_iid: b.job.pipeline_iid,
        at: b.job.finished_at,
        tests: b.tests,
        first: b.first,
        ask,
    }
}

/// The blocks of the Smart View that are broken now on the default branch: the last run of one of
/// its jobs failed, with tests of the block failing, or running for this block alone. Empty when the
/// Smart View is off, or has no map yet.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/map/broken", responses((status = 200, body = BrokenBlocks)), tag = "repository")]
pub async fn of_map(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<BrokenBlocks>> {
    let p = readable(&state, &v, &id).await?;
    let Some(shown) = kept_if_on(&state, &p, None).await? else { return Ok(Json(BrokenBlocks::default())) };
    let jobs = failed_now(&state, &p).await?;
    let list = read(&state, &shown, &jobs).await?;
    Ok(Json(answer(&state, &v, &p, list, ON_MAP).await?))
}

/// What fails now in one of the default branch's blocks, for the page about it.
pub(super) async fn of_block(
    state: &AppState,
    v: &Principal,
    p: &Project,
    shown: &ShownMap,
    block: &MapBlock,
) -> ApiResult<Option<BrokenBlock>> {
    let jobs = failed_now(state, p).await?;
    let mut list = read(state, shown, &jobs).await?;
    list.retain(|b| b.block.id == block.id);
    Ok(answer(state, v, p, list, 1).await?.blocks.pop())
}

/// The blocks of the Smart View a pipeline broke, while that is how they are: a job run again since
/// on its branch no longer tells. By its merge request's map when it has one, else the default
/// branch's.
#[utoipa::path(get, path = "/api/v1/projects/{id}/pipelines/{iid}/broken_blocks", responses((status = 200, body = BrokenBlocks)), tag = "ci")]
pub async fn of_pipeline(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<BrokenBlocks>> {
    let p = readable(&state, &v, &id).await?;
    let pl = cidb::pipeline_by_iid(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    if !svc::is_on(&state, p.id).await? {
        return Ok(Json(BrokenBlocks::default()));
    }
    let jobs = failed_there(&state, &p, &pl).await?;
    if jobs.is_empty() {
        return Ok(Json(BrokenBlocks::default()));
    }
    let Some(shown) = kept_or_default(&state, &p, pl.merge_request_id).await? else { return Ok(Json(BrokenBlocks::default())) };
    let list = read(&state, &shown, &jobs).await?;
    Ok(Json(answer(&state, &v, &p, list, OF_PIPELINE).await?))
}

/// The parts of your projects that broke within a week and still are, among those you know: you are
/// named for them, or made a fifth or more of their recent changes. The last to break first, five at
/// most.
#[utoipa::path(get, path = "/api/v1/user/broken_blocks", responses((status = 200, body = [YourBrokenBlock])), tag = "user")]
pub async fn yours(State(state): State<AppState>, SignedIn(u, v): SignedIn) -> ApiResult<Json<Vec<YourBrokenBlock>>> {
    if !svc::config(&state).await.map_err(ApiError::Internal)?.enabled {
        return Ok(Json(Vec::new()));
    }
    let since = Utc::now() - LATELY;
    let ids = db::failing_projects(&state.db, u.id, since, HOME_PROJECTS).await?;
    let reads: Vec<_> = ids.iter().map(|id| of_project(&state, &v, &u.username, *id, since)).collect();
    let found: Vec<_> = stream::iter(reads).buffered(PROJECTS_AT_ONCE).collect().await;
    let mut out: Vec<YourBrokenBlock> = Vec::new();
    for (id, found) in ids.iter().zip(found) {
        match found {
            Ok(found) => out.extend(found),
            // one that cannot be read hides none of the others
            Err(ApiError::Internal(e)) => tracing::warn!(project = id, error = %format!("{e:#}"), "what is broken in it could not be read"),
            // nothing of one whose code they may not read
            Err(_) => {}
        }
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.broken.at));
    out.truncate(HOME_BLOCKS);
    Ok(Json(out))
}

/// A project's blocks broken since `since` that `me` knows.
async fn of_project(state: &AppState, v: &Principal, me: &str, id: i64, since: DateTime<Utc>) -> ApiResult<Vec<YourBrokenBlock>> {
    let p = project_for(state, v, &id.to_string(), ProjectAction::ReadCode).await?;
    let mut jobs = failed_now(state, &p).await?;
    jobs.retain(|j| j.finished_at.is_some_and(|at| at > since));
    if jobs.is_empty() {
        return Ok(Vec::new());
    }
    let Some(row) = db::latest_ready(&state.db, p.id, None).await? else { return Ok(Vec::new()) };
    let Some(shown) = light(state, &p, &row).await? else { return Ok(Vec::new()) };
    let list = read(state, &shown, &jobs).await?;
    Ok(list
        .into_iter()
        .filter(|b| knows(b.block, me))
        .map(|b| YourBrokenBlock { project_path: p.full_path.clone(), broken: told(b, None) })
        .collect())
}

/// Whether someone knows a block, more than having changed it once: named for it, or one of those who
/// made a fifth or more of its recent changes.
fn knows(b: &MapBlock, me: &str) -> bool {
    let is = |name: &str| name.eq_ignore_ascii_case(me);
    b.owners.iter().any(|o| o.strip_prefix('@').is_some_and(is))
        || b.people.iter().take(b.bus_factor.unwrap_or(0)).any(|p| p.username.as_deref().is_some_and(is))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::smart_view::tests::{a_block, a_map};

    /// A failed job of the workflow `ci.yml`, ended `ago` minutes ago.
    fn job(id: i64, key: &str, ago: i64) -> LastJob {
        let at = Utc::now() - Duration::minutes(ago);
        LastJob {
            id,
            key: key.to_string(),
            name: key.to_string(),
            status: "failed".to_string(),
            allow_failure: false,
            started_at: Some(at),
            finished_at: Some(at),
            pipeline_iid: 1,
            pipeline_status: "failed".to_string(),
            pipeline_created_at: at,
            sha: "a".repeat(40),
            workflow: "ci".to_string(),
            workflow_file: ".forgust/workflows/ci.yml".to_string(),
        }
    }

    /// Why a job failed: by its script, its report naming these tests, each with its file.
    fn why(build_id: i64, tests: &[(&str, Option<&str>)]) -> JobFailure {
        JobFailure {
            build_id,
            by_its_script: true,
            unread: false,
            failed: tests.len() as i64,
            names: tests.iter().map(|(n, _)| n.to_string()).collect(),
            paths: tests.iter().map(|(_, p)| p.map(str::to_string)).collect(),
        }
    }

    /// Each block found broken: its id, the job that tells it, how many tests fail, the first ones.
    fn said(shown: &ShownMap, jobs: &[LastJob], why: &[JobFailure], files: &[(i64, &str, i64)]) -> Vec<String> {
        let files: Vec<_> = files.iter().map(|(b, p, n)| (*b, p.to_string(), *n)).collect();
        broken_by(shown, jobs, why, &files, Utc::now())
            .into_iter()
            .map(|b| format!("{} by {}: {} {}", b.block.id, b.job.name, b.tests, b.first.join(" ")).trim_end().to_string())
            .collect()
    }

    /// `all` runs for both blocks, `api` and `worker` for one each.
    fn shop() -> ShownMap {
        a_map(vec![a_block("api", "crates/api", &["ci/all", "ci/api"]), a_block("worker", "worker", &["ci/all", "ci/worker"])])
    }

    #[test]
    fn a_job_of_one_block_tells_it_broken() {
        let map = shop();
        assert_eq!(said(&map, &[job(1, "worker", 60)], &[why(1, &[])], &[]), ["worker by worker: 0"]);
        // its failing tests name no file of a block: they are its own all the same
        let tests = [("retry", None), ("backoff", Some("shared/retry.go"))];
        assert_eq!(
            said(&map, &[job(1, "worker", 60)], &[why(1, &tests)], &[(1, "shared/retry.go", 1)]),
            ["worker by worker: 2 retry backoff"]
        );
        // a job that runs for several tells nothing of any, nor one no block names
        assert!(said(&map, &[job(1, "all", 60), job(2, "lint", 60)], &[why(1, &[]), why(2, &[])], &[]).is_empty());
        // one the runner stopped, or that deploys, neither
        let stopped = JobFailure { by_its_script: false, ..why(1, &[]) };
        assert!(said(&map, &[job(1, "worker", 60)], &[stopped], &[]).is_empty());
    }

    #[test]
    fn tests_tell_the_block_they_are_in() {
        let map = shop();
        // of a job of both, the one whose tests fail; its own tests are named, not the others'
        let tests = [("gen", None), ("serves", Some("crates/api/src/main.rs")), ("starts", Some("crates/api/src/main.rs"))];
        let files = [(1, "crates/api/src/main.rs", 2), (1, "scripts/gen.py", 1)];
        assert_eq!(said(&map, &[job(1, "all", 60)], &[why(1, &tests)], &files), ["api by all: 2 serves starts"]);
        // of a job that runs for another alone, the one whose tests fail, not that other
        assert_eq!(said(&map, &[job(1, "worker", 60)], &[why(1, &tests)], &files), ["api by worker: 2 serves starts"]);
        // whatever stopped the job once its tests had failed
        let stopped = JobFailure { by_its_script: false, ..why(1, &tests) };
        assert_eq!(said(&map, &[job(1, "all", 60)], &[stopped], &files), ["api by all: 2 serves starts"]);
    }

    #[test]
    fn a_test_two_jobs_run_counts_once() {
        let tests = [("serves", Some("crates/api/src/main.rs"))];
        let file = "crates/api/src/main.rs";
        let jobs = [job(2, "api", 5), job(1, "all", 60)];
        assert_eq!(said(&shop(), &jobs, &[why(1, &tests), why(2, &tests)], &[(1, file, 1), (2, file, 1)]), ["api by api: 1 serves"]);
    }

    #[test]
    fn a_report_to_read_is_waited_for_a_moment() {
        let map = shop();
        let unread = |id| JobFailure { unread: true, ..why(id, &[]) };
        assert!(said(&map, &[job(1, "worker", 1)], &[unread(1)], &[]).is_empty());
        assert_eq!(said(&map, &[job(1, "worker", 60)], &[unread(1)], &[]), ["worker by worker: 0"], "never read");
    }

    #[test]
    fn the_last_to_break_comes_first() {
        let map = shop();
        let jobs = [job(3, "worker", 5), job(2, "api", 60)];
        assert_eq!(said(&map, &jobs, &[why(2, &[]), why(3, &[])], &[]), ["worker by worker: 0", "api by api: 0"]);
        // of one job, the one with the most tests failing
        let files = [(1, "crates/api/src/main.rs", 1), (1, "worker/retry.go", 3)];
        assert_eq!(said(&map, &[job(1, "all", 60)], &[why(1, &[])], &files), ["worker by all: 3", "api by all: 1"]);
    }

    #[test]
    fn who_knows_a_block() {
        let mut b = a_block("api", "crates/api", &[]);
        b.owners = vec!["@Ana".to_string(), "@acme/platform".to_string()];
        let person = |u: &str| crate::api::smart_view::MapPerson {
            name: u.to_string(),
            username: Some(u.to_string()),
            commits: 3,
            last: String::new(),
        };
        b.people = ["bob", "carol", "dave"].map(person).to_vec();
        b.bus_factor = Some(2);
        let known: Vec<&str> = ["ana", "bob", "Carol", "dave", "erin"].into_iter().filter(|u| knows(&b, u)).collect();
        assert_eq!(known, ["ana", "bob", "Carol"]);
        // six people or more share it: nobody in particular, but who is named
        b.bus_factor = Some(0);
        assert!(knows(&b, "ana") && !knows(&b, "bob"));
    }
}
