//! Environments and deployments: what was deployed where, stopping an
//! environment, and who may deploy (protected environments).

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Duration, Utc};
use forgust_db::environments::{self as edb, Deployment, Environment, EnvironmentSummary, ProtectedEnvironment, Shown};
use forgust_db::projects::Project;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::ci::JobDto;
use super::graph::{GraphChange, first_two};
use super::project_for;
use crate::auth::authz::ProjectAction;
use crate::auth::{Principal, SignedIn, Viewer};
use crate::ci::pipeline as pl;
use crate::error::{ApiError, ApiResult};
use crate::services;
use crate::services::graph::{Behind, Branch, Changes};
use crate::services::reach::{Standing, follows, reach};
use crate::services::versions;
use crate::state::AppState;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// available (default), stopped, or all.
    state: Option<String>,
    /// Also how far behind the default branch each is (`behind`), what is on its way there (`next`), whose work a review
    /// app shows (`merge_request`), and the versions of what was deployed from a branch.
    #[serde(default)]
    details: bool,
}

/// A deployment, and what it is called.
#[derive(Serialize, ToSchema)]
pub struct Deployed {
    #[serde(flatten)]
    pub deployment: Deployment,
    /// The tag it was deployed from, else the version its commit is tagged with. None for a commit that is none.
    pub version: Option<String>,
}

/// The versions some commits are, by the tags on them: what was deployed from a branch goes by the same name as what was
/// deployed from its tag.
#[derive(Default)]
pub(super) struct Names(HashMap<String, String>);

/// The commits whose tags are read at once, the first ones.
const NAMED: usize = 2000;

impl Names {
    /// Beside the deployments, never in their place: a commit whose tags are not read goes by its own number.
    pub(super) async fn of(state: &AppState, p: &Project, commits: Vec<&str>) -> Self {
        let mut seen = HashSet::new();
        let commits: Vec<String> = commits.into_iter().filter(|c| seen.insert(*c)).take(NAMED).map(str::to_owned).collect();
        let tags = state.storage.tags_on(p.id, &commits).await.unwrap_or_else(|e| {
            tracing::warn!(project_id = p.id, error = ?e, "the tags of what was deployed are not read");
            Vec::new()
        });
        Names(versions::of_commits(tags))
    }

    fn version(&self, git_ref: &str, tag: bool, sha: &str) -> Option<String> {
        if tag { Some(git_ref.to_owned()) } else { self.0.get(sha).cloned() }
    }

    pub(super) fn deployed(&self, deployment: Deployment) -> Deployed {
        Deployed { version: self.version(&deployment.git_ref, deployment.tag, &deployment.sha), deployment }
    }
}

/// How far behind the default branch what runs in an environment is.
#[derive(Serialize, ToSchema)]
pub struct EnvironmentBehind {
    /// The commits of the branch it does not have (20,000 at most), a merge being one: none, it is up to date.
    pub commits: usize,
    /// How many breaking changes are among them: a merge request is one.
    pub breaking: usize,
}

/// How far behind the default branch each environment that `follows` it is, by its id, from what runs there.
/// Beside the environments, never in their place: nothing is said of what git cannot tell.
async fn behind(state: &AppState, p: &Project, running: &[(&Environment, &Deployment)]) -> HashMap<i64, EnvironmentBehind> {
    let main = p.default_branch.as_deref();
    let asked: Vec<(i64, &str)> = running.iter().filter(|(e, d)| follows(e, Some(d), main)).map(|(e, d)| (e.id, d.sha.as_str())).collect();
    if asked.is_empty() {
        return HashMap::new();
    }
    let read = async {
        let (name, head) = super::repo::commit_of(state, p, None).await?;
        let commits: Vec<&str> = asked.iter().map(|(_, sha)| *sha).collect();
        Branch { state, project: p.id, name: &name, head: &head }.behind(&commits).await
    };
    let found = read.await.unwrap_or_else(|e| {
        tracing::warn!(project_id = p.id, error = ?e, "how far behind the environments are not read");
        HashMap::new()
    });
    let told = |(id, sha): (i64, &str)| {
        let Behind { commits, breaking } = *found.get(sha)?;
        Some((id, EnvironmentBehind { commits, breaking }))
    };
    asked.into_iter().filter_map(told).collect()
}

/// What a deployment changed of what ran there before it.
#[derive(Serialize, ToSchema)]
pub struct Brought {
    /// The deployment that went through before it, by its number.
    pub since: i64,
    /// How many commits it came with, or went back, a merge being one.
    pub commits: usize,
    /// Whether it went back.
    pub back: bool,
    /// How many breaking changes are among them: a merge request is one.
    pub breaking: usize,
    /// The first two of these changes: what breaks, then what is new, then what is repaired.
    pub changes: Vec<GraphChange>,
}

/// What changes at each of these steps, from a commit (the second of a pair) to another one. Beside the environments,
/// never in their place: nothing is said of what git cannot tell.
async fn steps(state: &AppState, p: &Project, pairs: &[(&str, &str)]) -> Vec<Option<Changes>> {
    if pairs.is_empty() {
        return Vec::new();
    }
    let read = async {
        let (name, head) = super::repo::commit_of(state, p, None).await?;
        Branch { state, project: p.id, name: &name, head: &head }.steps(pairs).await
    };
    read.await.unwrap_or_else(|e| {
        tracing::warn!(project_id = p.id, error = ?e, "what the deployments brought is not read");
        Vec::new()
    })
}

/// What each deployment changed, by its id: of those that went through, beside the one before. Nothing where each of the
/// two has commits of its own: it went neither forward nor back. From the newest to the oldest, as they are listed.
async fn brought(state: &AppState, p: &Project, deployments: &[Deployment]) -> HashMap<i64, Brought> {
    let went: Vec<&Deployment> = deployments.iter().filter(|d| d.status == "success").collect();
    let pairs: Vec<(&str, &str)> = went.windows(2).map(|w| (w[0].sha.as_str(), w[1].sha.as_str())).collect();
    let changed = |(w, found): (&[&Deployment], Option<Changes>)| {
        let found = found.filter(|c| c.commits == 0 || c.behind == 0)?;
        let (back, breaking) = (found.behind > 0, found.breaking());
        let brought = Brought { since: w[1].iid, commits: found.commits.max(found.behind), back, breaking, changes: first_two(found.told) };
        Some((w[0].id, brought))
    };
    went.windows(2).zip(steps(state, p, &pairs).await).filter_map(changed).collect()
}

/// Who may deploy to which of a project's environments, and stop them: push access
/// and, for a protected one, the level its rule asks. It only answers: what stops
/// one, or deploys to it, audits it.
pub(super) async fn deploy_rule(state: &AppState, v: &Principal, p: &Project) -> ApiResult<impl Fn(&str) -> bool + use<>> {
    let push = crate::auth::authz::asking(crate::auth::authz::can_project(state, v, ProjectAction::Push, p)).await?;
    let rules = edb::protected(&state.db, p.id).await?;
    let level = match v.user() {
        _ if v.is_admin() => forgust_db::access::OWNER,
        Some(u) => forgust_db::authz::project_level(&state.db, u.id, p.id).await?.unwrap_or(0),
        None => 0,
    };
    Ok(move |name: &str| push && crate::ci::environments::may_deploy_to(&rules, name, level))
}

#[derive(Serialize, ToSchema)]
pub struct EnvironmentRow {
    #[serde(flatten)]
    pub environment: Environment,
    /// The newest one, whatever became of it: it may wait, run or have failed.
    pub last_deployment: Option<Deployed>,
    /// Whether that one waits for someone to start its job. One that is `blocked` otherwise waits for its turn or its
    /// time, and starts by itself.
    pub to_start: bool,
    /// What runs there: the newest one that went through. None while none did, or once it is stopped.
    pub live: Option<Deployed>,
    /// Whether you may stop it, and deploy to it (a protected one asks for more than push access).
    pub can_stop: bool,
    /// Whether it is a review app: it shows a branch that is not the default one. Never production, staging nor testing,
    /// whatever is tried there for a while.
    pub review_app: bool,
    /// With `details`: how far behind the default branch what runs there is. None for what was deployed from
    /// another branch, but in production, and for what the default branch does not have.
    pub behind: Option<EnvironmentBehind>,
    /// With `details`, but of a review app: its newest deployment, while it waits, runs or has failed.
    pub next: Option<NextDeployment>,
    /// With `details`, of a review app: the merge request it shows.
    pub merge_request: Option<Shown>,
}

/// What the newest deployment of an environment does once it goes through, beside what runs there.
#[derive(Serialize, ToSchema)]
pub struct NextDeployment {
    /// Whether you may start it, when it waits for someone (`to_start`): you may deploy there and run jobs on its ref.
    pub can_start: bool,
    /// What its job asks to confirm first, if anything.
    pub confirmation: Option<String>,
    /// The commits it brings, and those it takes away. None while nothing runs there, and for what git cannot tell.
    pub commits: Option<usize>,
    pub behind: Option<usize>,
    /// How many breaking changes are among the first ones, or, when it brings none, among the others.
    pub breaking: usize,
    /// When it waits for someone: where what it deploys runs already, the closest to production.
    pub already: Option<Already>,
}

/// An environment that has what another one waits for, since then.
#[derive(Clone, Serialize, ToSchema)]
pub struct Already {
    pub id: i64,
    pub name: String,
    pub since: DateTime<Utc>,
}

/// What is on its way to each of these environments, by its id.
async fn on_the_way(
    state: &AppState,
    v: &Principal,
    p: &Project,
    of: &[&EnvironmentSummary],
    may_deploy: impl Fn(&str) -> bool,
) -> ApiResult<HashMap<i64, NextDeployment>> {
    let coming = |d: &&Deployment| !matches!(d.status.as_str(), "success" | "canceled" | "skipped");
    let of: Vec<(&EnvironmentSummary, &Deployment)> =
        of.iter().filter_map(|e| Some((*e, e.last_deployment.as_ref().filter(coming)?))).collect();
    if of.is_empty() {
        return Ok(HashMap::new());
    }
    let may_run = crate::ci::may_run_on(state, v, p).await?;
    let over: Vec<(i64, (&str, &str))> =
        of.iter().filter_map(|(e, d)| Some((e.environment.id, (d.sha.as_str(), e.live.as_ref()?.sha.as_str())))).collect();
    let pairs: Vec<(&str, &str)> = over.iter().map(|(_, pair)| *pair).collect();
    let mut changes: HashMap<i64, Changes> =
        over.iter().map(|(id, _)| *id).zip(steps(state, p, &pairs).await).filter_map(|(id, c)| Some((id, c?))).collect();
    let mut found = HashMap::new();
    let mut places: HashMap<&str, Vec<Already>> = HashMap::new();
    for (e, d) in of {
        let id = e.environment.id;
        let (mut confirmation, mut already) = (None, None);
        if e.to_start {
            if let Some(b) = d.build_id {
                let job = forgust_db::ci::build(&state.db, b).await?;
                confirmation = job.as_ref().and_then(|b| JobDto::from(b).manual_confirmation);
            }
            if !places.contains_key(d.sha.as_str()) {
                // from production down
                let here = reach(state, p, std::slice::from_ref(&d.sha)).await.map(|r| r.environments).unwrap_or_default();
                let since = |p: services::reach::Place| match p.standing {
                    Standing::Here(Some(since)) => Some(Already { id: p.environment.id, name: p.environment.name, since }),
                    _ => None,
                };
                places.insert(&d.sha, here.into_iter().filter_map(since).collect());
            }
            already = places[d.sha.as_str()].iter().find(|place| place.id != id).cloned();
        }
        let changes = changes.remove(&id);
        found.insert(
            id,
            NextDeployment {
                can_start: e.to_start && may_deploy(&e.environment.name) && may_run(&d.git_ref, d.tag),
                confirmation,
                commits: changes.as_ref().map(|c| c.commits),
                behind: changes.as_ref().map(|c| c.behind),
                breaking: changes.map_or(0, |c| c.breaking()),
                already,
            },
        );
    }
    Ok(found)
}

/// Environments of the project: what runs in each, their last deployment and whether you may stop them.
#[utoipa::path(get, path = "/api/v1/projects/{id}/environments", params(ListQuery), responses((status = 200, body = [EnvironmentRow])), tag = "ci")]
pub async fn list(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Vec<EnvironmentRow>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let filter = match q.state.as_deref() {
        None | Some("available") => Some("available"),
        Some("stopped") => Some("stopped"),
        Some("all") => None,
        Some(_) => return Err(ApiError::bad("state is available, stopped or all")),
    };
    let mut conn = state.db.acquire().await?;
    let list = edb::list(&mut conn, p.id, filter).await?;
    drop(conn);
    let may_deploy = deploy_rule(&state, &v, &p).await?;
    let (mut far, mut coming, mut shown, mut names) = (HashMap::new(), HashMap::new(), HashMap::new(), Names::default());
    if q.details {
        let (others, ours): (Vec<_>, Vec<_>) = list.iter().partition(|e| shows_a_branch(&p, e));
        let running: Vec<_> = ours.iter().filter_map(|e| Some((&e.environment, e.live.as_ref()?))).collect();
        let theirs: Vec<i64> = others.iter().filter_map(|e| Some(e.live.as_ref().or(e.last_deployment.as_ref())?.id)).collect();
        let merge_requests = edb::shown(&state.db, &theirs);
        let named: Vec<&str> = ours.iter().flat_map(|e| e.live.iter().chain(&e.last_deployment)).map(|d| d.sha.as_str()).collect();
        let (behind, next, its, named) = tokio::join!(
            behind(&state, &p, &running),
            on_the_way(&state, &v, &p, &ours, &may_deploy),
            merge_requests,
            Names::of(&state, &p, named)
        );
        (far, coming, shown, names) = (behind, next?, its?.into_iter().collect(), named);
    }
    let row = |e: EnvironmentSummary| {
        let (id, can_stop, review_app) = (e.environment.id, may_deploy(&e.environment.name), shows_a_branch(&p, &e));
        EnvironmentRow {
            environment: e.environment,
            last_deployment: e.last_deployment.map(|d| names.deployed(d)),
            to_start: e.to_start,
            live: e.live.map(|d| names.deployed(d)),
            can_stop,
            review_app,
            behind: far.remove(&id),
            next: coming.remove(&id),
            merge_request: shown.remove(&id),
        }
    };
    Ok(Json(list.into_iter().map(row).collect()))
}

/// Whether an environment is a review app, from what runs there, or else from its newest deployment.
fn review_app(p: &Project, e: &Environment, d: Option<&Deployment>) -> bool {
    d.is_some() && !matches!(e.tier.as_str(), "staging" | "testing") && !follows(e, d, p.default_branch.as_deref())
}

fn shows_a_branch(p: &Project, e: &EnvironmentSummary) -> bool {
    review_app(p, &e.environment, e.live.as_ref().or(e.last_deployment.as_ref()))
}

/// A deployment that went through, or failed.
#[derive(Serialize, ToSchema)]
pub struct RecentDeployment {
    pub environment_id: i64,
    pub iid: i64,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub tag: bool,
    pub sha: String,
    /// The tag it was deployed from, else the version its commit is tagged with. None for a commit that is none.
    pub version: Option<String>,
    /// Whether it went through; else it failed.
    pub success: bool,
    /// When it did.
    pub at: DateTime<Utc>,
}

/// How far back [`recent`] goes, in days: two weeks as anyone's clock counts them.
const RECENT: i64 = 15;
/// The deployments read of each environment: past them, how it started is not told.
const RECENT_EACH: i64 = 1000;

/// What ran where in the last two weeks, but in review apps: the deployments that went through or failed, from the oldest,
/// after the one that ran before them. A thousand of each environment at most.
#[utoipa::path(get, path = "/api/v1/projects/{id}/environments/recent", responses((status = 200, body = [RecentDeployment])), tag = "ci")]
pub async fn recent(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<Vec<RecentDeployment>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let mut conn = state.db.acquire().await?;
    let list = edb::list(&mut conn, p.id, Some("available")).await?;
    let ours: Vec<i64> = list.iter().filter(|e| !shows_a_branch(&p, e)).map(|e| e.environment.id).collect();
    let deployed = edb::lately(&mut *conn, &ours, Utc::now() - Duration::days(RECENT), RECENT_EACH).await?;
    drop(conn);
    // the newest first: those that are named
    let names = Names::of(&state, &p, deployed.iter().rev().map(|d| d.sha.as_str()).collect()).await;
    let one = |d: edb::Lately| RecentDeployment {
        version: names.version(&d.git_ref, d.tag, &d.sha),
        environment_id: d.environment_id,
        iid: d.iid,
        git_ref: d.git_ref,
        tag: d.tag,
        sha: d.sha,
        success: d.went,
        at: d.at,
    };
    Ok(Json(deployed.into_iter().map(one).collect()))
}

/// A deployment, with the pipeline and the merge request it came from.
#[derive(Serialize, ToSchema)]
pub struct DeploymentRow {
    #[serde(flatten)]
    pub deployed: Deployed,
    /// The title of its commit; none for one git no longer has.
    pub title: Option<String>,
    /// Whether it waits for someone to start its job.
    pub to_start: bool,
    /// Whether you may run its job, when it can run: you may deploy there and run jobs on its ref.
    pub can_run: bool,
    /// The pipeline of its job.
    pub pipeline_iid: Option<i64>,
    /// That pipeline's merge request, or the one whose merge made its commit.
    pub merge_request: Option<forgust_db::merge_requests::MrRef>,
    /// How long its job ran, in seconds, the wait to start it apart (once it finished).
    pub job_duration: Option<f64>,
    /// What it changed, once it went through; none for the first of all, and where each of the two has commits of its own.
    pub brought: Option<Brought>,
    /// When you may deploy it again (`…/again`), the way that goes from what runs there.
    pub again: Option<Again>,
}

/// Which way deploying an older deployment again goes.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Again {
    /// It takes what runs there back: a roll back.
    Back,
    /// It brings what is there no more, or not yet: a version that was rolled back.
    Forward,
}

#[derive(Serialize, ToSchema)]
pub struct EnvironmentDetail {
    #[serde(flatten)]
    pub environment: Environment,
    /// Its last 100 deployments, the newest first, and what runs there if that is an older one.
    pub deployments: Vec<DeploymentRow>,
    /// What runs there, by its number: the newest one that went through. None while none did, or once it is stopped.
    pub live: Option<i64>,
    pub protected: bool,
    /// Protected: the role it asks for at least to deploy to it or stop it (developer, maintainer or owner).
    pub deploy_role: Option<String>,
    /// Whether you may stop it, and deploy to it.
    pub can_stop: bool,
    /// Whether something is being deployed there, or is about to by itself: nothing is deployed again meanwhile.
    pub busy: bool,
    /// Whether it is a review app, as the list says it.
    pub review_app: bool,
    /// Of a review app: the merge request it shows.
    pub merge_request: Option<Shown>,
    /// How far behind the default branch what runs there is, as the list says it with `details`.
    pub behind: Option<EnvironmentBehind>,
}

/// Which of these deployments, whose jobs the viewer may run, can be deployed again, by their ids, and the way each goes:
/// those that went through and are not what runs there, whose job can run once more. [`deploy_again`] asks the same of one.
async fn repeatable(state: &AppState, p: &Project, live: &Deployment, deployments: &[&Deployment]) -> ApiResult<HashMap<i64, Again>> {
    let ids: Vec<i64> = deployments.iter().filter(|d| d.status == "success" && d.sha != live.sha).map(|d| d.id).collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let jobs = edb::last_attempts(&state.db, &ids).await?;
    let done: HashSet<i64> = jobs.into_iter().filter(|j| pl::is_complete(&j.status)).map(|j| j.deployment_id).collect();
    let of: Vec<&Deployment> = deployments.iter().copied().filter(|d| done.contains(&d.id)).collect();
    let commits: Vec<&str> = of.iter().map(|d| d.sha.as_str()).collect();
    let places = async {
        let (name, head) = super::repo::commit_of(state, p, None).await?;
        Branch { state, project: p.id, name: &name, head: &head }.places().await
    };
    // off the default branch's line, each is compared with what runs there
    let places = places.await.unwrap_or_default();
    let back = Branch { state, project: p.id, name: &live.git_ref, head: &live.sha }.goes_back(&commits, &places).await;
    let way = |d: &Deployment| Some((d.id, if *back.get(&d.sha)? { Again::Back } else { Again::Forward }));
    Ok(of.into_iter().filter_map(way).collect())
}

/// One environment: its last 100 deployments and what each brought, whether it is protected and whether you may stop it.
#[utoipa::path(get, path = "/api/v1/projects/{id}/environments/{env_id}", responses((status = 200, body = EnvironmentDetail)), tag = "ci")]
pub async fn show(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, env_id)): Path<(String, i64)>,
) -> ApiResult<Json<EnvironmentDetail>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let e = edb::find(&state.db, p.id, env_id).await?.ok_or(ApiError::NotFound)?;
    let mut deployments = edb::deployments(&state.db, e.id, 100).await?;
    let live = edb::last_success(&state.db, e.id).await?.filter(|_| e.state == "available");
    if let Some(live) = live.as_ref().filter(|l| !deployments.iter().any(|d| d.id == l.id)) {
        // the hundred after it all wait, or failed
        deployments.push(live.clone());
    }
    // the strictest rule that matches it is the one that holds
    let level = edb::protected(&state.db, p.id).await?.iter().filter(|r| r.matches(&e.name)).map(|r| r.deploy_access_level).max();
    let can_stop = deploy_rule(&state, &v, &p).await?(&e.name);
    let may_run = crate::ci::may_run_on(&state, &v, &p).await?;
    let runs: Vec<&Deployment> = deployments.iter().filter(|d| can_stop && may_run(&d.git_ref, d.tag)).collect();
    let can_run: HashSet<i64> = runs.iter().map(|d| d.id).collect();
    let far = async {
        match &live {
            Some(d) => behind(&state, &p, &[(&e, d)]).await.remove(&e.id),
            None => None,
        }
    };
    let again = async {
        match &live {
            Some(live) => repeatable(&state, &p, live, &runs).await,
            None => Ok(HashMap::new()),
        }
    };
    let titles = async {
        let shas: Vec<String> = deployments.iter().map(|d| d.sha.clone()).collect::<HashSet<_>>().into_iter().collect();
        let commits = state.storage.commits_named(p.id, &shas).await.unwrap_or_else(|e| {
            tracing::warn!(project_id = p.id, error = ?e, "the titles of what was deployed are not read");
            Vec::new()
        });
        commits.into_iter().map(|c| (c.id, c.subject)).collect::<HashMap<_, _>>()
    };
    let names = Names::of(&state, &p, deployments.iter().map(|d| d.sha.as_str()).collect());
    let (behind, mut brought, again, titles, names) = tokio::join!(far, brought(&state, &p, &deployments), again, titles, names);
    let again = again?;
    let ids: Vec<i64> = deployments.iter().map(|d| d.id).collect();
    let mut origins: HashMap<i64, edb::DeploymentOrigin> =
        edb::origins(&state.db, &ids).await?.into_iter().map(|o| (o.deployment_id, o)).collect();
    let shows = live.as_ref().or(deployments.first());
    let review_app = review_app(&p, &e, shows);
    let shown = match shows.filter(|_| review_app) {
        Some(d) => edb::shown(&state.db, &[d.id]).await?.pop().map(|(_, m)| m),
        None => None,
    };
    let deployments = deployments
        .into_iter()
        .map(|d| {
            let o = origins.remove(&d.id);
            DeploymentRow {
                title: titles.get(&d.sha).cloned(),
                to_start: o.as_ref().is_some_and(|o| o.to_start),
                can_run: can_run.contains(&d.id),
                pipeline_iid: o.as_ref().and_then(|o| o.pipeline_iid),
                job_duration: o.as_ref().and_then(|o| o.job_duration),
                merge_request: o.and_then(|o| o.merge_request),
                brought: brought.remove(&d.id),
                again: again.get(&d.id).copied(),
                deployed: names.deployed(d),
            }
        })
        .collect();
    Ok(Json(EnvironmentDetail {
        busy: edb::is_busy(&state.db, e.id).await?,
        environment: e,
        deployments,
        live: live.map(|d| d.iid),
        protected: level.is_some(),
        deploy_role: level.map(|l| forgust_db::access::name(l).to_owned()),
        can_stop,
        review_app,
        merge_request: shown,
        behind,
    }))
}

/// Deploy again what an environment ran before: the job of that deployment runs once more, as you. What came after it is taken
/// away (a roll back), or, for one that was rolled back, what it had comes back.
#[utoipa::path(post, path = "/api/v1/projects/{id}/environments/{env_id}/deployments/{deployment_iid}/again", responses((status = 200, body = JobDto)), tag = "ci")]
pub async fn deploy_again(
    State(state): State<AppState>,
    SignedIn(me, principal): SignedIn,
    Path((id, env_id, iid)): Path<(String, i64, i64)>,
) -> ApiResult<Json<JobDto>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Push).await?;
    let e = edb::find(&state.db, p.id, env_id).await?.ok_or(ApiError::NotFound)?;
    let d = edb::deployment(&state.db, e.id, iid).await?.ok_or(ApiError::NotFound)?;
    if !deploy_rule(&state, &principal, &p).await?(&e.name) {
        return Err(ApiError::forbidden("this environment is protected: you may not deploy to it"));
    }
    if !crate::ci::may_run(&state, &principal, &p, &d.git_ref, d.tag).await? {
        return Err(ApiError::forbidden("you cannot run jobs for this ref"));
    }
    // one at a time: two people going back at once would both find the place free
    let mut lock = state.db.begin().await?;
    let first: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("deploy-again:{}", e.id))
        .fetch_one(&mut *lock)
        .await?;
    let live = edb::last_success(&state.db, e.id).await?.filter(|_| e.state == "available");
    let Some(live) = live else { return Err(ApiError::conflict("nothing runs in this environment")) };
    if d.status != "success" || d.sha == live.sha {
        return Err(ApiError::conflict("only an older deployment that went through can be deployed again"));
    }
    if !first || edb::is_busy(&state.db, e.id).await? {
        return Err(ApiError::conflict("something is being deployed there: wait for it, or cancel its job"));
    }
    let job = edb::last_attempts(&state.db, &[d.id]).await?.pop().filter(|j| pl::is_complete(&j.status));
    let Some(job) = job else { return Err(ApiError::conflict("the job of this deployment can't run again")) };
    let build = forgust_db::ci::build(&state.db, job.build_id).await?.ok_or(ApiError::NotFound)?;
    let new = pl::retry_job(&state, &build, Some(me.id), pl::Turn::Wait).await?;
    lock.commit().await?;
    let version = Names::of(&state, &p, vec![&d.sha]).await.version(&d.git_ref, d.tag, &d.sha);
    let version = version.unwrap_or_else(|| d.sha.chars().take(8).collect());
    let details = json!({ "environment": e.name, "version": version, "sha": d.sha, "previous": live.sha });
    services::audit(&state, &principal, "deployed_again", Some(("project", p.id)), details, None).await;
    let b = forgust_db::ci::build(&state.db, new).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(JobDto::from(&b)))
}

/// Stop an environment: its `on_stop` job runs (as you), or it is marked stopped.
#[utoipa::path(post, path = "/api/v1/projects/{id}/environments/{env_id}/stop", responses((status = 200, body = Environment)), tag = "ci")]
pub async fn stop(
    State(state): State<AppState>,
    SignedIn(me, principal): SignedIn,
    Path((id, env_id)): Path<(String, i64)>,
) -> ApiResult<Json<Environment>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Push).await?;
    let e = edb::find(&state.db, p.id, env_id).await?.ok_or(ApiError::NotFound)?;
    if !deploy_rule(&state, &principal, &p).await?(&e.name) {
        return Err(ApiError::forbidden("this environment is protected: you may not stop it"));
    }
    crate::ci::environments::stop(&state, p.id, e.id, Some(me.id)).await?;
    let after = edb::find(&state.db, p.id, env_id).await?.ok_or(ApiError::NotFound)?;
    // with an `on_stop` job, that job deploys (and says so)
    if e.state != "stopped" && after.state == "stopped" {
        let rules = edb::protected(&state.db, p.id).await?;
        let enough = |own: i16| crate::ci::environments::may_deploy_to(&rules, &e.name, own);
        crate::auth::authz::past_rule(&state, &principal, p.id, "Deploy", enough).await;
    }
    services::audit(&state, &principal, "environment_stopped", Some(("project", p.id)), json!({ "environment": e.name }), None).await;
    Ok(Json(after))
}

/// Delete a stopped environment and its deployment history.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/environments/{env_id}", responses((status = 200)), tag = "ci")]
pub async fn delete(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, env_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let e = edb::find(&state.db, p.id, env_id).await?.ok_or(ApiError::NotFound)?;
    if !edb::delete(&state.db, p.id, env_id).await? {
        return Err(ApiError::conflict("only a stopped environment can be deleted"));
    }
    services::audit(&state, &principal, "environment_deleted", Some(("project", p.id)), json!({ "environment": e.name }), None).await;
    Ok(Json(json!({ "ok": true })))
}

/// Protected environments of the project: names or globs and the access level deploying to them needs.
#[utoipa::path(get, path = "/api/v1/projects/{id}/protected_environments", responses((status = 200, body = [ProtectedEnvironment])), tag = "ci")]
pub async fn protected(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<ProtectedEnvironment>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    Ok(Json(edb::protected(&state.db, p.id).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct ProtectEnvironment {
    /// A name or a glob (`review/*`).
    pub name: String,
    /// developer, maintainer (default) or owner.
    #[serde(default)]
    pub deploy_access_level: Option<String>,
}

/// Protect an environment name or glob, or change the level it asks for deploying (Maintainers only).
#[utoipa::path(post, path = "/api/v1/projects/{id}/protected_environments", request_body = ProtectEnvironment, responses((status = 200, body = [ProtectedEnvironment])), tag = "ci")]
pub async fn protect(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<ProtectEnvironment>,
) -> ApiResult<Json<Vec<ProtectedEnvironment>>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let name = req.name.trim();
    if name.is_empty() || name.len() > 255 || globset::Glob::new(name).is_err() {
        return Err(ApiError::bad("invalid environment name or pattern"));
    }
    let level = match req.deploy_access_level.as_deref().unwrap_or("maintainer") {
        "developer" => forgust_db::access::DEVELOPER,
        "maintainer" => forgust_db::access::MAINTAINER,
        "owner" => forgust_db::access::OWNER,
        _ => return Err(ApiError::bad("deploy_access_level is developer, maintainer or owner")),
    };
    let previous = edb::protected(&state.db, p.id).await?.into_iter().find(|e| e.name == name).map(|e| e.deploy_access_level);
    edb::protect(&state.db, p.id, name, level).await?;
    let details = json!({ "name": name, "level": level, "previous_level": previous });
    services::audit(&state, &principal, "environment_protected", Some(("project", p.id)), details, None).await;
    Ok(Json(edb::protected(&state.db, p.id).await?))
}

/// Remove an environment's protection (project admins).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/protected_environments/{pe_id}", responses((status = 200)), tag = "ci")]
pub async fn unprotect(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path((id, pe_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let previous = edb::protected(&state.db, p.id).await?.into_iter().find(|e| e.id == pe_id);
    if !edb::unprotect(&state.db, p.id, pe_id).await? {
        return Err(ApiError::NotFound);
    }
    let details = json!({
        "id": pe_id,
        "name": previous.as_ref().map(|e| &e.name),
        "previous_level": previous.as_ref().map(|e| e.deploy_access_level),
    });
    services::audit(&state, &principal, "environment_unprotected", Some(("project", p.id)), details, None).await;
    Ok(Json(json!({ "ok": true })))
}
