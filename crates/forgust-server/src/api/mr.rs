//! Merge request API (M3).

use std::convert::Infallible;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use std::collections::HashMap;

use crate::services::stack::{StackBadge, StackView};
use crate::services::stored_secrets::{self, Owner};
use forgust_db::issues::{self as idb, Label};
use forgust_db::merge_requests::{self as mrdb, ApprovalRule, MergeRequest, MrDiff, Note};
use forgust_db::people::{Reviewer, UserBrief};
use forgust_db::projects::Project;
use forgust_db::webhooks::{Delivery, Webhook};
use forgust_storage::DiffOptions;
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_stream::wrappers::BroadcastStream;
use utoipa::ToSchema;

use super::{group_for, project_for};
use crate::auth::authz::{GroupAction, ProjectAction, can_project};
use crate::auth::{SignedIn, Viewer};
use crate::error::{ApiError, ApiResult};
use crate::events::Audience;
use crate::services::mr::{self, MappedPosition, MergeMethod, MergeStatus, NewPosition};
use crate::services::turns::{self, Turn};
use crate::state::{AppState, ResponseCache};

async fn load(
    state: &AppState,
    principal: &crate::auth::Principal,
    id: &str,
    iid: i64,
    action: ProjectAction,
) -> ApiResult<(Project, MergeRequest)> {
    let p = project_for(state, principal, id, action).await?;
    let m = mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    Ok((p, m))
}

#[derive(Deserialize)]
pub struct ListQuery {
    #[serde(default = "opened")]
    state: String,
    #[serde(default)]
    search: String,
    #[serde(default = "one")]
    page: i64,
    #[serde(default = "per")]
    per_page: i64,
    author_id: Option<i64>,
    assignee_id: Option<i64>,
    reviewer_id: Option<i64>,
    /// A milestone title, `None` (none set) or `Any`.
    milestone: Option<String>,
    /// A label's name.
    label: Option<String>,
}

fn opened() -> String {
    "opened".into()
}
fn one() -> i64 {
    1
}
fn per() -> i64 {
    20
}

#[derive(Serialize, ToSchema)]
pub struct MrListItem {
    #[serde(flatten)]
    pub merge_request: MergeRequest,
    pub labels: Vec<Label>,
    pub assignees: Vec<UserBrief>,
    pub reviewers: Vec<Reviewer>,
    pub stack: Option<StackBadge>,
    pub author_name: Option<String>,
    /// Comments written by people that everyone who sees it sees (neither system notes nor internal ones).
    pub notes_count: i64,
}

/// What a list shows of these merge requests, in their order.
pub(super) async fn items(state: &AppState, list: Vec<MergeRequest>) -> ApiResult<Vec<MrListItem>> {
    let ids = list.iter().map(|m| m.id).collect::<Vec<_>>();
    let mut labels = labels_by_mr(state, &ids).await?;
    let (mut assignees, mut reviewers) = people_by_mr(state, &ids).await?;
    let mut stacks = crate::services::stack::badges(state, &list).await?;
    let (names, notes) = tokio::try_join!(mrdb::author_names(&state.db, &ids), mrdb::user_notes_counts(&state.db, &ids))?;
    let (mut names, notes): (HashMap<i64, String>, HashMap<i64, i64>) = (names.into_iter().collect(), notes.into_iter().collect());
    Ok(list
        .into_iter()
        .map(|m| MrListItem {
            stack: stacks.remove(&m.id),
            labels: labels.remove(&m.id).unwrap_or_default(),
            assignees: assignees.remove(&m.id).unwrap_or_default(),
            reviewers: reviewers.remove(&m.id).unwrap_or_default(),
            author_name: names.remove(&m.id),
            notes_count: notes.get(&m.id).copied().unwrap_or(0),
            merge_request: m,
        })
        .collect())
}

/// Assignees and reviewers per MR id.
pub(crate) async fn people_by_mr(state: &AppState, ids: &[i64]) -> ApiResult<(HashMap<i64, Vec<UserBrief>>, HashMap<i64, Vec<Reviewer>>)> {
    let (a, r) = tokio::try_join!(forgust_db::people::mr_assignees(&state.db, ids), forgust_db::people::mr_reviewers(&state.db, ids))?;
    Ok((forgust_db::group_by_id(a), forgust_db::group_by_id(r)))
}

async fn labels_by_mr(state: &AppState, ids: &[i64]) -> ApiResult<HashMap<i64, Vec<Label>>> {
    Ok(forgust_db::group_by_id(idb::labels_of_mrs(&state.db, ids).await?))
}

#[derive(Serialize, ToSchema)]
pub struct MrCount {
    pub opened: i64,
    pub merged: i64,
    pub closed: i64,
}

/// How many merge requests are in each state (cheaper than listing them), with
/// the list's filters (`state`, `page` and `per_page` are ignored).
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests_count", responses((status = 200, body = MrCount)), tag = "merge_requests")]
pub async fn count(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<MrCount>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let people = mrdb::PeopleFilter {
        author_id: q.author_id,
        assignee_id: q.assignee_id,
        reviewer_id: q.reviewer_id,
        milestone_id: crate::services::milestones::filter(&state, p.id, q.milestone.as_deref()).await?,
        label: q.label.as_deref().map(str::trim).filter(|l| !l.is_empty()),
    };
    let (opened, merged, closed) = mrdb::count_by_state(&state.db, p.id, &q.search, people).await?;
    Ok(Json(MrCount { opened, merged, closed }))
}

/// The project's merge requests, 20 a page, by state (`opened` by default), search, author, assignee, reviewer, milestone or label.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests", responses((status = 200, body = [MrListItem])), tag = "merge_requests")]
pub async fn list(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Vec<MrListItem>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    if !["opened", "closed", "merged", "all"].contains(&q.state.as_str()) {
        return Err(ApiError::bad("state must be opened, closed, merged or all"));
    }
    let (per, offset) = super::page_window(q.page, q.per_page);
    let people = mrdb::PeopleFilter {
        author_id: q.author_id,
        assignee_id: q.assignee_id,
        reviewer_id: q.reviewer_id,
        milestone_id: crate::services::milestones::filter(&state, p.id, q.milestone.as_deref()).await?,
        label: q.label.as_deref().map(str::trim).filter(|l| !l.is_empty()),
    };
    let list = mrdb::list(&state.db, p.id, &q.state, &q.search, people, per, offset).await?;
    Ok(Json(items(&state, list).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct LabelsBody {
    /// Label names; replaces the current labels.
    pub labels: Vec<String>,
}

/// Replace the merge request's labels; a system note records the change (who may push).
#[utoipa::path(put, path = "/api/v1/projects/{id}/merge_requests/{iid}/labels", request_body = LabelsBody, responses((status = 200, body = [Label])), tag = "merge_requests")]
pub async fn set_labels(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
    Json(req): Json<LabelsBody>,
) -> ApiResult<Json<Vec<Label>>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    let labels = mr::set_labels(&state, &p0, &p, &m, &req.labels).await?;
    Ok(Json(labels))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateMr {
    pub source_branch: String,
    pub target_branch: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub squash: bool,
    pub assignee_ids: Option<Vec<i64>>,
    pub reviewer_ids: Option<Vec<i64>>,
    /// Stack on this open MR: the target becomes its source branch (ADR-0019).
    pub stack_on_iid: Option<i64>,
    /// Delete the source branch when the MR merges. Off by default, as in
    /// GitLab's API (the web form ticks it).
    pub remove_source_branch: Option<bool>,
    /// A milestone of the project.
    pub milestone_id: Option<i64>,
}

/// Open a merge request from a source branch, into the default branch unless another target is given (who may push).
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests", request_body = CreateMr, responses((status = 200, body = MergeRequest)), tag = "merge_requests")]
pub async fn create(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<CreateMr>,
) -> ApiResult<Json<MergeRequest>> {
    // authorize before reading anything about the project (no existence oracle)
    let p = project_for(&state, &p0, &id, ProjectAction::Push).await?;
    let parent_branch = match req.stack_on_iid {
        Some(iid) => {
            Some(mrdb::find(&state.db, p.id, iid).await?.ok_or_else(|| ApiError::bad(format!("no merge request !{iid}")))?.source_branch)
        }
        None => None,
    };
    let target = req
        .target_branch
        .clone()
        .or(parent_branch)
        .or(p.default_branch.clone())
        .ok_or_else(|| ApiError::bad("target_branch is required"))?;
    let m = mr::create(
        &state,
        &p0,
        &p,
        mr::CreateMr {
            source_branch: &req.source_branch,
            target_branch: &target,
            title: &req.title,
            description: &req.description,
            draft: req.draft,
            squash: req.squash,
            stack_on: req.stack_on_iid,
            remove_source_branch: req.remove_source_branch.unwrap_or(false),
        },
    )
    .await?;
    crate::services::people::set_mr(&state, &p0, &p, &m, req.assignee_ids.as_deref(), req.reviewer_ids.as_deref()).await?;
    if req.milestone_id.is_some() {
        crate::services::milestones::set_merge_request(&state, &p0, &p, &m, req.milestone_id).await?;
        return Ok(Json(mrdb::find(&state.db, p.id, m.iid).await?.ok_or(ApiError::NotFound)?));
    }
    Ok(Json(m))
}

/// An issue a merge request closes.
#[derive(Serialize, ToSchema)]
pub struct ClosedIssue {
    pub iid: i64,
    pub title: String,
    /// opened or closed
    pub state: String,
}

#[derive(Serialize, ToSchema)]
pub struct MrDetail {
    #[serde(flatten)]
    pub merge_request: MergeRequest,
    /// The issues its description closes when it merges (`Closes #12`), those the viewer may see.
    pub closes_issues: Vec<ClosedIssue>,
    /// Newest first.
    pub versions: Vec<MrDiff>,
    pub approvals: Vec<mrdb::Approval>,
    pub can_edit: bool,
    pub can_approve: bool,
    /// Reporter+: may write (and reads) internal comments.
    pub can_comment_internal: bool,
    pub approved_by_me: bool,
    /// Sanitized HTML of the description (Markdown).
    pub description_html: String,
    pub labels: Vec<Label>,
    pub assignees: Vec<UserBrief>,
    pub reviewers: Vec<Reviewer>,
    /// The stack this MR belongs to, bottom first (ADR-0019).
    pub stack: Option<StackView>,
    /// Who set auto-merge, when it is on.
    pub auto_merge_user: Option<UserBrief>,
}

/// A merge request with its diff versions, approvals, labels, assignees, reviewers, stack and what the viewer may do.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests/{iid}", responses((status = 200, body = MrDetail)), tag = "merge_requests")]
pub async fn show(State(state): State<AppState>, Viewer(v): Viewer, Path((id, iid)): Path<(String, i64)>) -> ApiResult<Json<MrDetail>> {
    let (p, m) = load(&state, &v, &id, iid, ProjectAction::ReadCode).await?;
    let versions = mrdb::diffs(&state.db, m.id).await?;
    let approvals = mrdb::approvals(&state.db, m.id, p.id).await?;
    let me = v.direct_user().map(|u| u.id);
    let can_edit = crate::auth::authz::asking(mr::may_edit(&state, &v, &p, &m)).await.is_ok();
    let role = crate::auth::authz::project_role(&state, &v, &p).await?;
    let level = role.level;
    let labels = labels_by_mr(&state, &[m.id]).await?.remove(&m.id).unwrap_or_default();
    let (mut assignees, mut reviewers) = people_by_mr(&state, &[m.id]).await?;
    let stack = crate::services::stack::view(&state, &p, &m).await?;
    // a stack's layers all land on its trunk
    let lands_on = stack.as_ref().map_or(m.target_branch.as_str(), |s| s.trunk.as_str());
    let closing = crate::services::refs::closes(&p, lands_on, &m.description);
    let closes_issues = match closing.is_empty() {
        true => Vec::new(),
        false => forgust_db::issues::titles(&state.db, p.id, &closing, v.search_viewer())
            .await?
            .into_iter()
            .map(|(iid, title, state)| ClosedIssue { iid, title, state })
            .collect(),
    };
    let auto_merge_user = match m.auto_merge_by {
        Some(id) => forgust_db::users::find(&state.db, id).await?.map(|u| UserBrief { id: u.id, username: u.username, name: u.name }),
        None => None,
    };
    Ok(Json(MrDetail {
        closes_issues,
        auto_merge_user,
        stack,
        labels,
        assignees: assignees.remove(&m.id).unwrap_or_default(),
        reviewers: reviewers.remove(&m.id).unwrap_or_default(),
        approved_by_me: me.is_some_and(|me| approvals.iter().any(|a| a.user_id == me)),
        can_approve: me.is_some() && level >= forgust_db::access::REPORTER && m.author_id != me && m.state == "opened",
        can_edit,
        can_comment_internal: crate::auth::authz::allows(&v, &role, ProjectAction::ReadInternal, &p),
        description_html: crate::services::refs::render(&state, &p, &m.description, &m.target_branch, true, v.search_viewer()).await,
        versions,
        approvals,
        merge_request: m,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct UpdateMr {
    pub title: Option<String>,
    pub description: Option<String>,
    pub draft: Option<bool>,
    pub target_branch: Option<String>,
    /// Replace the assignees (user ids).
    pub assignee_ids: Option<Vec<i64>>,
    /// Replace the review requests (user ids); kept reviewers keep their state.
    pub reviewer_ids: Option<Vec<i64>>,
    pub remove_source_branch: Option<bool>,
    /// Put it on a milestone (`0`: take it off).
    pub milestone_id: Option<i64>,
}

/// Edit a merge request: title, description, draft, target branch, assignees, reviewers, milestone, source branch removal.
#[utoipa::path(put, path = "/api/v1/projects/{id}/merge_requests/{iid}", request_body = UpdateMr, responses((status = 200, body = MergeRequest)), tag = "merge_requests")]
pub async fn update(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
    Json(req): Json<UpdateMr>,
) -> ApiResult<Json<MergeRequest>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    mr::may_edit(&state, &p0, &p, &m).await?;
    crate::services::people::set_mr(&state, &p0, &p, &m, req.assignee_ids.as_deref(), req.reviewer_ids.as_deref()).await?;
    if let Some(r) = req.remove_source_branch {
        mrdb::set_remove_source_branch(&state.db, m.id, r).await?;
    }
    if req.milestone_id.is_some() {
        crate::services::milestones::set_merge_request(&state, &p0, &p, &m, req.milestone_id).await?;
    }
    let change = mr::DetailsChange {
        title: req.title.as_deref(),
        description: req.description.as_deref(),
        draft: req.draft,
        target_branch: req.target_branch.as_deref(),
        from_model: false,
    };
    mr::update_details(&state, &p0, &p, &m, change).await?;
    Ok(Json(mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?))
}

/// Close a merge request (not a merged one).
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/close", responses((status = 200, body = MergeRequest)), tag = "merge_requests")]
pub async fn close(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<MergeRequest>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    Ok(Json(mr::set_open(&state, &p0, &p, &m, false).await?))
}

/// Reopen a closed merge request, unless another one is open for the same branches.
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/reopen", responses((status = 200, body = MergeRequest)), tag = "merge_requests")]
pub async fn reopen(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<MergeRequest>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    Ok(Json(mr::set_open(&state, &p0, &p, &m, true).await?))
}

/// Where a merge request stands: what its merge waits for, and whose turn it is.
#[derive(Serialize, ToSchema)]
pub struct MrStatus {
    #[serde(flatten)]
    pub status: MergeStatus,
    /// What is left to do next, and by whom; none once it is merged or closed.
    pub turn: Option<Turn>,
}

/// Whether the merge request can be merged now: blockers, conflicts, approvals, pipeline, the head SHA to merge, and whose turn it is.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests/{iid}/merge_status", responses((status = 200, body = MrStatus)), tag = "merge_requests")]
pub async fn merge_status(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<MrStatus>> {
    let (p, m) = load(&state, &v, &id, iid, ProjectAction::ReadCode).await?;
    let status = mr::merge_status(&state, &v, &p, &m).await?;
    let turn = match m.state.as_str() {
        "opened" => Some(turns::of_one(&state, &v, &p, &m, &status).await?),
        _ => None,
    };
    Ok(Json(MrStatus { status, turn }))
}

/// Put the merge request on its target's merge train.
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/merge_train", responses((status = 200, body = forgust_db::merge_trains::Car)), tag = "merge_requests")]
pub async fn add_to_train(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
    body: Option<Json<crate::services::merge_train::TrainOptions>>,
) -> ApiResult<Json<forgust_db::merge_trains::Car>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    let opts = body.map(|Json(o)| o).unwrap_or_default();
    Ok(Json(crate::services::merge_train::add(&state, &p0, &p, &m, opts).await?))
}

/// Take the merge request off its merge train (whoever added it, or someone who may merge).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/merge_requests/{iid}/merge_train", responses((status = 200)), tag = "merge_requests")]
pub async fn remove_from_train(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    crate::services::merge_train::remove(&state, &p0, &p, &m).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct TrainQuery {
    target_branch: Option<String>,
}

/// The project's merge trains, in order (the first car of each merges next).
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_trains", responses((status = 200, body = [forgust_db::merge_trains::Car])), tag = "merge_requests")]
pub async fn merge_trains(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<TrainQuery>,
) -> ApiResult<Json<Vec<forgust_db::merge_trains::Car>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    Ok(Json(forgust_db::merge_trains::cars(&state.db, p.id, q.target_branch.as_deref()).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct MergeRequestBody {
    pub method: Option<MergeMethod>,
    /// The source head the user reviewed (from merge_status.head_sha).
    pub sha: Option<String>,
    /// Default: the MR's own choice (`remove_source_branch`).
    pub remove_source_branch: Option<bool>,
    pub message: Option<String>,
}

/// Merge the merge request now if every check passes; `sha` guards against unseen pushes (who may merge into the target).
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/merge", request_body = MergeRequestBody, responses((status = 200, body = MergeRequest)), tag = "merge_requests")]
pub async fn merge(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
    Json(req): Json<MergeRequestBody>,
) -> ApiResult<Json<MergeRequest>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    let method = req.method.unwrap_or(if m.squash { MergeMethod::Squash } else { MergeMethod::Merge });
    let opts = mr::MergeOptions {
        method,
        expected_head: req.sha.as_deref(),
        remove_source_branch: req.remove_source_branch.unwrap_or(m.remove_source_branch),
        message: req.message.as_deref(),
        train: None,
    };
    Ok(Json(mr::merge(&state, &p0, &p, &m, opts).await?))
}

#[derive(Deserialize, Default, ToSchema)]
#[serde(default)]
pub struct RevertBody {
    /// The branch to undo it on; none: the one it was merged into.
    pub branch: Option<String>,
    /// The commit's message, in place of the one Forgust writes.
    pub message: Option<String>,
    /// The new branch's name, in place of the one Forgust gives it.
    pub source_branch: Option<String>,
}

/// Undo a merged merge request: a commit on a new branch, and a merge request that brings it.
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/revert", request_body = RevertBody, responses((status = 200, body = crate::services::replay::Replayed)), tag = "merge_requests")]
pub async fn revert(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
    Json(req): Json<RevertBody>,
) -> ApiResult<Json<crate::services::replay::Replayed>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    let onto = req.branch.as_deref().unwrap_or(&m.target_branch);
    let asked = crate::services::replay::Asked {
        onto,
        message: req.message.as_deref(),
        source: req.source_branch.as_deref(),
        ..Default::default()
    };
    let done = crate::services::replay::revert_merge_request(&state, &p0, &p, &m, asked).await?;
    done.map(Json).map_err(|f| ApiError::conflict(f.short(onto)))
}

/// Rebase an open merge request's source branch onto its target; answers the new `head_sha`.
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/rebase", responses((status = 200)), tag = "merge_requests")]
pub async fn rebase(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    let sha = mr::rebase_source(&state, &p0, &p, &m).await?;
    Ok(Json(json!({ "head_sha": sha })))
}

/// Approve the merge request as the caller.
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/approve", responses((status = 200)), tag = "merge_requests")]
pub async fn approve(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    mr::approve(&state, &p0, &p, &m, true).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Take back the caller's approval of the merge request.
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/unapprove", responses((status = 200)), tag = "merge_requests")]
pub async fn unapprove(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    mr::approve(&state, &p0, &p, &m, false).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct VersionQuery {
    version: Option<i32>,
    /// Compare two versions: the diff from this version's head to `version`'s head, in the files
    /// the merge request changes.
    from_version: Option<i32>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

pub(crate) fn pick(versions: &[MrDiff], v: Option<i32>) -> ApiResult<&MrDiff> {
    match v {
        Some(n) => versions.iter().find(|d| d.version == n).ok_or(ApiError::NotFound),
        None => versions.first().ok_or(ApiError::NotFound),
    }
}

/// The commits of one version of a merge request (the latest by default), up to 500.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests/{iid}/commits", params(("version" = Option<i32>, Query, description = "A diff version; the latest without one")), responses((status = 200, body = [forgust_storage::CommitInfo])), tag = "merge_requests")]
pub async fn commits(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
    Query(q): Query<VersionQuery>,
) -> ApiResult<Response> {
    let (p, m) = load(&state, &v, &id, iid, ProjectAction::ReadCode).await?;
    let versions = mrdb::diffs(&state.db, m.id).await?;
    let d = pick(&versions, q.version)?;
    let key = ResponseCache::key(p.id, "mrcommits", &[&d.base_sha, &d.head_sha]);
    cached(&state, key, || async {
        let mut log = state.storage.log_between(p.id, &d.base_sha, &d.head_sha, 500).await?;
        crate::services::people::link_commits(&state, &mut log).await;
        Ok(log)
    })
    .await
}

/// The diff of a merge request version (the latest by default), or between two versions, a page of files at a time.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests/{iid}/diff", responses((status = 200, body = forgust_storage::Diff)), tag = "merge_requests")]
pub async fn diff(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
    Query(q): Query<VersionQuery>,
) -> ApiResult<Response> {
    let (p, m) = load(&state, &v, &id, iid, ProjectAction::ReadCode).await?;
    let versions = mrdb::diffs(&state.db, m.id).await?;
    let to = pick(&versions, q.version)?;
    let from = q.from_version.map(|n| pick(&versions, Some(n))).transpose()?;
    let from_sha = from.map_or(&to.base_sha, |f| &f.head_sha).clone();
    // between the two, the target's own commits came along (merged in, or the branch rebased onto
    // them): what they changed elsewhere is not the merge request's
    let target_moved = from.filter(|f| f.base_sha != to.base_sha);
    let max = state.cfg.limits.max_diff_files_per_page;
    let opts = DiffOptions {
        offset: q.offset,
        limit: q.limit.unwrap_or(max).clamp(1, max),
        max_lines_per_file: state.cfg.limits.max_diff_lines_per_file,
        paths: None,
    };
    let bases = target_moved.map(|f| format!("{}..{}", f.base_sha, to.base_sha)).unwrap_or_default();
    let key = ResponseCache::key(p.id, "mrdiff", &[&from_sha, &to.head_sha, &bases, &opts.offset.to_string(), &opts.limit.to_string()]);
    cached(&state, key, || async {
        let mut opts = opts;
        if let Some(f) = target_moved {
            let mut own = state.storage.changed_paths(p.id, None, &f.base_sha, &f.head_sha).await?;
            own.extend(state.storage.changed_paths(p.id, None, &to.base_sha, &to.head_sha).await?);
            opts.paths = Some(own);
        }
        let mut d = state.storage.diff(p.id, Some(&from_sha), &to.head_sha, opts).await?;
        super::repo::highlight_diff(&state, p.id, &mut d).await;
        Ok(d)
    })
    .await
}

use super::repo::cached;

#[derive(Serialize, ToSchema)]
pub struct NoteDto {
    #[serde(flatten)]
    pub note: Note,
    /// Version the comment was written on.
    pub version: Option<i32>,
    /// Where the thread sits on the requested version; null when outdated.
    pub position: Option<MappedPosition>,
    pub outdated: bool,
    /// Sanitized HTML of the body (Markdown).
    pub body_html: String,
}

/// The merge request's comments and threads, placed on a diff version (internal ones for Reporters and up).
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests/{iid}/notes", responses((status = 200, body = [NoteDto])), tag = "merge_requests")]
pub async fn notes(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
    Query(q): Query<VersionQuery>,
) -> ApiResult<Json<Vec<NoteDto>>> {
    let (p, m) = load(&state, &v, &id, iid, ProjectAction::ReadCode).await?;
    let versions = mrdb::diffs(&state.db, m.id).await?;
    let target = pick(&versions, q.version).ok();
    let mut out = Vec::new();
    let members = can_project(&state, &v, ProjectAction::ReadInternal, &p).await?;
    let notes = mrdb::notes(&state.db, m.id, members).await?;
    let bodies: Vec<&str> = notes.iter().map(|n| n.body.as_str()).collect();
    let mut html = crate::services::refs::render_many(&state, &p, &bodies, &m.target_branch, true, v.search_viewer()).await.into_iter();
    for n in notes {
        let version = n.diff_id.and_then(|d| versions.iter().find(|v| v.id == d)).map(|v| v.version);
        let (position, outdated) = match (n.head_sha.is_some() && n.parent_id.is_none(), target) {
            (true, Some(t)) => {
                let pos = mr::map_position(&state, p.id, &n, t).await?;
                let outdated = pos.is_none();
                (pos, outdated)
            }
            _ => (None, false),
        };
        let body_html = html.next().unwrap_or_default();
        out.push(NoteDto { note: n, version, position, outdated, body_html });
    }
    Ok(Json(out))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateNote {
    pub body: String,
    pub parent_id: Option<i64>,
    pub position: Option<NewPosition>,
    /// Seen only by the project's Reporters and up (who alone may write one).
    #[serde(default)]
    pub internal: bool,
}

/// Comment on a merge request, reply to a thread (`parent_id`) or comment on a diff line (`position`).
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/notes", request_body = CreateNote, responses((status = 200, body = Note)), tag = "merge_requests")]
pub async fn create_note(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
    Json(req): Json<CreateNote>,
) -> ApiResult<Json<Note>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    Ok(Json(mr::add_note(&state, &p0, &p, &m, &req.body, req.parent_id, req.position, req.internal).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct EditNote {
    pub body: String,
}

/// Edit a comment on a merge request (its author only).
#[utoipa::path(put, path = "/api/v1/projects/{id}/merge_requests/{iid}/notes/{note_id}", request_body = EditNote, responses((status = 200)), tag = "merge_requests")]
pub async fn edit_note(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid, note_id)): Path<(String, i64, i64)>,
    Json(req): Json<EditNote>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    mr::edit_note(&state, &p0, &p, &m, note_id, Some(&req.body)).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Delete a comment on a merge request (its author, or a Maintainer).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/merge_requests/{iid}/notes/{note_id}", responses((status = 200)), tag = "merge_requests")]
pub async fn delete_note(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid, note_id)): Path<(String, i64, i64)>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    mr::edit_note(&state, &p0, &p, &m, note_id, None).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, ToSchema)]
pub struct ResolveBody {
    pub resolved: bool,
}

/// Resolve or reopen a thread by its first comment (the MR's or the thread's author, or anyone who may push).
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/notes/{note_id}/resolve", request_body = ResolveBody, responses((status = 200)), tag = "merge_requests")]
pub async fn resolve_note(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid, note_id)): Path<(String, i64, i64)>,
    Json(req): Json<ResolveBody>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    mr::resolve_thread(&state, &p0, &p, &m, note_id, req.resolved).await?;
    Ok(Json(json!({ "ok": true })))
}

// ------------------------------------------------------------------ approval rules

/// The project's approval rules.
#[utoipa::path(get, path = "/api/v1/projects/{id}/approval_rules", responses((status = 200, body = [ApprovalRule])), tag = "merge_requests")]
pub async fn rules(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<Vec<ApprovalRule>>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    Ok(Json(mrdb::rules(&state.db, p.id).await?))
}

#[derive(Deserialize, ToSchema)]
pub struct RuleBody {
    pub name: String,
    pub approvals_required: i16,
    /// reporter, developer, maintainer or owner
    #[serde(default = "developer")]
    pub min_access_level: String,
}

fn developer() -> String {
    "developer".into()
}

/// Add an approval rule, or change the one with that name (project admins); answers every rule.
#[utoipa::path(post, path = "/api/v1/projects/{id}/approval_rules", request_body = RuleBody, responses((status = 200, body = [ApprovalRule])), tag = "merge_requests")]
pub async fn upsert_rule(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path(id): Path<String>,
    Json(req): Json<RuleBody>,
) -> ApiResult<Json<Vec<ApprovalRule>>> {
    let p = project_for(&state, &p0, &id, ProjectAction::Admin).await?;
    let level = forgust_db::access::parse(&req.min_access_level)
        .filter(|l| *l >= 20)
        .ok_or_else(|| ApiError::bad("min_access_level must be reporter or above"))?;
    if !(1..=20).contains(&req.approvals_required) || req.name.trim().is_empty() {
        return Err(ApiError::bad("a name and 1-20 required approvals are needed"));
    }
    let previous = mrdb::rules(&state.db, p.id).await?.into_iter().find(|r| r.name == req.name.trim());
    mrdb::upsert_rule(&state.db, p.id, req.name.trim(), req.approvals_required, level).await?;
    crate::services::audit(
        &state,
        &p0,
        "approval_rule_set",
        Some(("project", p.id)),
        json!({
            "name": req.name,
            "required": req.approvals_required,
            "min_access_level": level,
            "previous": previous.as_ref().map(rule_json),
        }),
        None,
    )
    .await;
    Ok(Json(mrdb::rules(&state.db, p.id).await?))
}

/// What an approval rule asked, for the audit log.
fn rule_json(r: &ApprovalRule) -> Value {
    json!({ "required": r.approvals_required, "min_access_level": r.min_access_level })
}

/// Delete an approval rule (project admins).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/approval_rules/{rule_id}", responses((status = 200)), tag = "merge_requests")]
pub async fn delete_rule(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, rule_id)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let p = project_for(&state, &p0, &id, ProjectAction::Admin).await?;
    let previous = mrdb::rules(&state.db, p.id).await?.into_iter().find(|r| r.id == rule_id);
    if !mrdb::delete_rule(&state.db, p.id, rule_id).await? {
        return Err(ApiError::NotFound);
    }
    let details = json!({
        "id": rule_id,
        "name": previous.as_ref().map(|r| &r.name),
        "previous": previous.as_ref().map(rule_json),
    });
    crate::services::audit(&state, &p0, "approval_rule_removed", Some(("project", p.id)), details, None).await;
    Ok(Json(json!({ "ok": true })))
}

// ------------------------------------------------------------------ webhooks

#[derive(Deserialize, ToSchema)]
pub struct HookBody {
    pub url: String,
    pub secret: Option<String>,
    /// push, merge_request, note, release, pipeline, build
    pub events: Vec<String>,
    /// `generic` (default: the JSON payload) or a chat app: `slack`,
    /// `mattermost`, `discord`, `matrix`, `teams`.
    pub format: Option<String>,
}

async fn hook_owner(state: &AppState, principal: &crate::auth::Principal, kind: &str, id: &str) -> ApiResult<(Option<i64>, Option<i64>)> {
    Ok(match kind {
        "projects" => (Some(project_for(state, principal, id, ProjectAction::Admin).await?.id), None),
        "groups" => (None, Some(group_for(state, principal, id, GroupAction::Admin).await?.id)),
        _ => return Err(ApiError::NotFound),
    })
}

/// The webhooks of a project or a group (`{kind}`: `projects` or `groups`; admins).
#[utoipa::path(get, path = "/api/v1/{kind}/{id}/hooks", responses((status = 200, body = [Webhook])), tag = "projects")]
pub async fn list_hooks(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((kind, id)): Path<(String, String)>,
) -> ApiResult<Json<Vec<Webhook>>> {
    let (pid, nid) = hook_owner(&state, &p0, &kind, &id).await?;
    Ok(Json(forgust_db::webhooks::list(&state.db, pid, nid).await?))
}

/// Add a webhook to a project or a group (`{kind}`: `projects` or `groups`; admins); answers every webhook.
#[utoipa::path(post, path = "/api/v1/{kind}/{id}/hooks", request_body = HookBody, responses((status = 200, body = [Webhook])), tag = "projects")]
pub async fn create_hook(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((kind, id)): Path<(String, String)>,
    Json(req): Json<HookBody>,
) -> ApiResult<Json<Vec<Webhook>>> {
    let (pid, nid) = hook_owner(&state, &p0, &kind, &id).await?;
    crate::services::webhooks::validate_url(&req.url)?;
    if req.events.is_empty() || req.events.iter().any(|e| !crate::services::webhooks::EVENTS.contains(&e.as_str())) {
        return Err(ApiError::bad(format!("events must be among {}", crate::services::webhooks::EVENTS.join(", "))));
    }
    let format = req.format.as_deref().filter(|f| !f.is_empty()).unwrap_or("generic");
    if !crate::services::chat::FORMATS.contains(&format) {
        return Err(ApiError::bad(format!("format must be one of {}", crate::services::chat::FORMATS.join(", "))));
    }
    let sealed = match req.secret.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(seal_hook_secret(&state, pid, s).await?),
        None => None,
    };
    forgust_db::webhooks::create(&state.db, pid, nid, &req.url, sealed.as_deref(), &req.events, format).await?;
    let target = crate::services::owner_target(pid, nid);
    let details = json!({ "url": hook_site(&req.url), "events": req.events, "format": format });
    crate::services::audit(&state, &p0, "webhook_added", target, details, None).await;
    Ok(Json(forgust_db::webhooks::list(&state.db, pid, nid).await?))
}

async fn seal_hook_secret(state: &AppState, project_id: Option<i64>, secret: &str) -> ApiResult<String> {
    let valid = |secret: &str| crate::services::webhooks::standard_key(secret).map(drop);
    stored_secrets::seal_if(state, project_id.map_or(Owner::Group, Owner::Project), secret, valid).await
}

#[derive(Deserialize, ToSchema)]
pub struct HookSecretBody {
    pub secret: String,
}

/// Give a webhook another secret, which turns it on if it was off (`{kind}`: `projects` or `groups`; admins).
#[utoipa::path(put, path = "/api/v1/{kind}/{id}/hooks/{hook_id}/secret", request_body = HookSecretBody, responses((status = 200, body = Webhook)), tag = "projects")]
pub async fn set_hook_secret(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((kind, id, hook_id)): Path<(String, String, i64)>,
    Json(req): Json<HookSecretBody>,
) -> ApiResult<Json<Webhook>> {
    let (pid, nid) = hook_owner(&state, &p0, &kind, &id).await?;
    if req.secret.is_empty() {
        return Err(ApiError::bad("a secret is needed"));
    }
    let sealed = seal_hook_secret(&state, pid, &req.secret).await?;
    let hook = forgust_db::webhooks::set_secret(&state.db, hook_id, pid, nid, &sealed).await?.ok_or(ApiError::NotFound)?;
    let target = crate::services::owner_target(pid, nid);
    crate::services::audit(&state, &p0, "webhook_secret_changed", target, json!({ "url": hook_site(&hook.url) }), None).await;
    Ok(Json(hook))
}

/// Where a webhook goes, for the audit log: its site alone, as a chat app's whole address lets
/// whoever has it post there.
fn hook_site(url: &str) -> String {
    url::Url::parse(url).map(|u| u.origin().ascii_serialization()).unwrap_or_default()
}

/// Delete a webhook of a project or a group (`{kind}`: `projects` or `groups`; admins).
#[utoipa::path(delete, path = "/api/v1/{kind}/{id}/hooks/{hook_id}", responses((status = 200)), tag = "projects")]
pub async fn delete_hook(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((kind, id, hook_id)): Path<(String, String, i64)>,
) -> ApiResult<Json<Value>> {
    let (pid, nid) = hook_owner(&state, &p0, &kind, &id).await?;
    let hook = forgust_db::webhooks::find(&state.db, hook_id).await?;
    if !forgust_db::webhooks::delete(&state.db, hook_id, pid, nid).await? {
        return Err(ApiError::NotFound);
    }
    let details = json!({ "url": hook.as_ref().map(|h| hook_site(&h.url)), "events": hook.as_ref().map(|h| &h.events) });
    let target = crate::services::owner_target(pid, nid);
    crate::services::audit(&state, &p0, "webhook_removed", target, details, None).await;
    Ok(Json(json!({ "ok": true })))
}

/// A webhook's recent deliveries (`{kind}`: `projects` or `groups`; admins).
#[utoipa::path(get, path = "/api/v1/{kind}/{id}/hooks/{hook_id}/deliveries", responses((status = 200, body = [Delivery])), tag = "projects")]
pub async fn hook_deliveries(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((kind, id, hook_id)): Path<(String, String, i64)>,
) -> ApiResult<Json<Vec<Delivery>>> {
    let (pid, nid) = hook_owner(&state, &p0, &kind, &id).await?;
    let hook = forgust_db::webhooks::find(&state.db, hook_id).await?.ok_or(ApiError::NotFound)?;
    if hook.project_id != pid || hook.namespace_id != nid {
        return Err(ApiError::NotFound);
    }
    Ok(Json(forgust_db::webhooks::deliveries(&state.db, hook_id, forgust_db::webhooks::KEPT_DELIVERIES).await?))
}

// ------------------------------------------------------------------ live updates

#[derive(Deserialize)]
pub struct EventsQuery {
    /// Projects this tab watches (comma-separated IDs; none: only the
    /// caller's own events, their inbox).
    #[serde(default)]
    projects: String,
}

/// How long a live stream lives before the browser reconnects (and is
/// authenticated again: a revoked session ends there).
const EVENTS_LIFETIME: Duration = Duration::from_secs(600);

/// Live updates: a server-sent events stream for the web app, not a JSON answer.
///
/// One SSE stream per browser tab (architecture: Frontend). The tab lists the
/// projects it shows; events of other projects, or of projects the viewer cannot
/// read, are never sent. Topics change by reconnecting with a new list.
#[utoipa::path(get, path = "/api/v1/events", params(("projects" = Option<String>, Query, description = "Projects to watch, comma-separated IDs (at most 20); none: only the caller's own events")), responses((status = 200, content_type = "text/event-stream")), tag = "user")]
pub async fn events(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Query(q): Query<EventsQuery>,
) -> ApiResult<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>> {
    let mut allowed = Vec::new();
    for id in q.projects.split(',').filter(|s| !s.is_empty()).take(20) {
        let pid: i64 = id.parse().map_err(|_| ApiError::bad("projects must be numeric IDs"))?;
        if let Some(p) = forgust_db::projects::find(&state.db, pid).await?
            && can_project(&state, &v, ProjectAction::ReadCode, &p).await?
        {
            allowed.push(pid);
        }
    }
    // access is looked at again (once a minute by default) when an event comes: a member
    // removed from a project stops hearing about it
    let me = v.direct_user().map(|u| u.id);
    let checked = std::sync::Arc::new(tokio::sync::Mutex::new((allowed, std::time::Instant::now())));
    let stopping = state.stopping.clone();
    let stream = futures::StreamExt::filter_map(BroadcastStream::new(state.events.subscribe()), move |ev| {
        let (state, v, checked) = (state.clone(), v.clone(), checked.clone());
        async move {
            let ev = ev.ok()?;
            // a person's own events (their inbox changed): whatever the projects watched
            let project_id = match ev.audience() {
                Audience::User(id) => return (Some(id) == me).then(|| Ok(SseEvent::default().json_data(&ev).unwrap_or_default())),
                Audience::Project(id) => id,
            };
            let mut guard = checked.lock().await;
            if !guard.0.contains(&project_id) {
                return None;
            }
            if guard.1.elapsed() >= Duration::from_secs(state.cfg.limits.events_recheck_secs) {
                let mut still = Vec::new();
                for pid in guard.0.iter().copied() {
                    if let Ok(Some(p)) = forgust_db::projects::find(&state.db, pid).await
                        && can_project(&state, &v, ProjectAction::ReadCode, &p).await.unwrap_or(false)
                    {
                        still.push(pid);
                    }
                }
                *guard = (still, std::time::Instant::now());
                if !guard.0.contains(&project_id) {
                    return None;
                }
            }
            Some(Ok(SseEvent::default().json_data(&ev).unwrap_or_default()))
        }
    });
    // or until the server stops: the tab then asks again, and finds it back or another one
    let stream = futures::StreamExt::take_until(stream, async move {
        let _ = tokio::time::timeout(EVENTS_LIFETIME, stopping.cancelled()).await;
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))))
}

/// Ask a reviewer to look again.
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/reviewers/{user_id}/rerequest", responses((status = 200)), tag = "merge_requests")]
pub async fn rerequest_review(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid, user_id)): Path<(String, i64, i64)>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    crate::services::people::rerequest(&state, &p0, &p, &m, user_id).await?;
    Ok(Json(json!({})))
}

/// Block merging until the caller approves or is asked to review again.
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/request_changes", request_body = RequestChangesBody, responses((status = 200)), tag = "merge_requests")]
pub async fn request_changes(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
    body: Option<Json<RequestChangesBody>>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    let comment = body.and_then(|Json(b)| b.body);
    crate::services::people::request_changes(&state, &p0, &p, &m, comment.as_deref()).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize, ToSchema)]
pub struct RequestChangesBody {
    /// What to change: posted as a comment that carries the verdict.
    #[serde(default)]
    pub body: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct StackOnBody {
    /// The open MR to stack on; this MR must target its source branch.
    pub on_iid: i64,
}

/// Put this MR on top of another (ADR-0019).
#[utoipa::path(put, path = "/api/v1/projects/{id}/merge_requests/{iid}/stack", request_body = StackOnBody, responses((status = 200, body = MrDetail)), tag = "merge_requests")]
pub async fn stack_on(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
    Json(req): Json<StackOnBody>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    crate::services::stack::stack_on(&state, &p0, &p, &m, req.on_iid).await?;
    Ok(Json(json!({})))
}

/// Take this MR, and the layers above it, out of its stack.
#[utoipa::path(delete, path = "/api/v1/projects/{id}/merge_requests/{iid}/stack", responses((status = 200)), tag = "merge_requests")]
pub async fn leave_stack(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    crate::services::stack::leave(&state, &p0, &p, &m).await?;
    Ok(Json(json!({})))
}

/// Rebase every open layer of the stack onto the branch below it.
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/stack/rebase", responses((status = 200)), tag = "merge_requests")]
pub async fn rebase_stack(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    let moved = crate::services::stack::rebase(&state, &p0, &p, &m).await?;
    Ok(Json(json!({ "rebased": moved })))
}

#[derive(Deserialize, ToSchema)]
pub struct AutoMergeBody {
    pub method: Option<MergeMethod>,
    /// The source head the user reviewed (from merge_status.head_sha).
    pub sha: Option<String>,
    /// Default: the MR's own choice.
    pub remove_source_branch: Option<bool>,
    /// A pipeline that fails cancels it, even where the project does not require one to succeed.
    #[serde(default)]
    pub needs_pipeline: bool,
}

#[derive(Serialize, ToSchema)]
pub struct AutoMergeResult {
    pub outcome: crate::services::auto_merge::Outcome,
    pub merge_request: MergeRequest,
}

/// Merge when every check passes (at once when they already do).
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/auto_merge", request_body = AutoMergeBody, responses((status = 200, body = AutoMergeResult)), tag = "merge_requests")]
pub async fn auto_merge(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
    Json(req): Json<AutoMergeBody>,
) -> ApiResult<Json<AutoMergeResult>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    let method = req.method.unwrap_or(if m.squash { MergeMethod::Squash } else { MergeMethod::Merge });
    let wanted = crate::services::auto_merge::Wanted {
        method,
        sha: req.sha.as_deref(),
        remove_source: req.remove_source_branch.unwrap_or(m.remove_source_branch),
        needs_pipeline: req.needs_pipeline,
    };
    let outcome = crate::services::auto_merge::enable(&state, &p0, &p, &m, wanted).await?;
    let merge_request = mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(AutoMergeResult { outcome, merge_request }))
}

/// Turn auto-merge off (who set it, the author, or someone who may merge).
#[utoipa::path(delete, path = "/api/v1/projects/{id}/merge_requests/{iid}/auto_merge", responses((status = 200, body = MergeRequest)), tag = "merge_requests")]
pub async fn cancel_auto_merge(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<MergeRequest>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    crate::services::auto_merge::disable(&state, &p0, &p, &m).await?;
    Ok(Json(mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?))
}

/// Commit a comment's suggested change to the source branch.
#[utoipa::path(post, path = "/api/v1/projects/{id}/merge_requests/{iid}/notes/{note_id}/apply_suggestion", responses((status = 200)), tag = "merge_requests")]
pub async fn apply_suggestion(
    State(state): State<AppState>,
    SignedIn(_, p0): SignedIn,
    Path((id, iid, note_id)): Path<(String, i64, i64)>,
) -> ApiResult<Json<Value>> {
    let (p, m) = load(&state, &p0, &id, iid, ProjectAction::ReadCode).await?;
    let sha = crate::services::suggestions::apply(&state, &p0, &p, &m, note_id).await?;
    Ok(Json(json!({ "head_sha": sha })))
}
