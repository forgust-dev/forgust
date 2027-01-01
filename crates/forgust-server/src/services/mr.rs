//! Merge requests (M3): versions, merge checks, server-side merges, note positions.
//!
//! Server-made ref updates bypass the pre-receive hook, so this module enforces the
//! protected-branch merge rules itself, holds the repo lock like a push, updates the
//! target with compare-and-swap, and enqueues the same post-receive job a push does.

use std::collections::{BTreeSet, HashMap, HashSet};

use forgust_db::access::{DEVELOPER, MAINTAINER};
use forgust_db::ci::ProjectCiSettings;
use forgust_db::merge_requests::{self as mrdb, ApprovalRule, MergeRequest, MrDiff, NewDiff, NewMergeRequest, Note, Position};
use forgust_db::projects::Project;
use forgust_db::protected_branches::ProtectedBranch;
use forgust_db::users::User;
use forgust_storage::{DiffOptions, Identity, StorageError, ZERO_OID, map_old_line_to_new};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use super::audit;
use super::quotas::Room;
use crate::auth::Principal;
use crate::auth::authz::{ProjectAction, ProjectRole, can_project, past_role, past_rule, project_role, require_project};
use crate::error::{ApiError, ApiResult};
use crate::events::Event;
use crate::jobs::{PostReceive, RefUpdate};
use crate::state::AppState;

pub fn head_ref(iid: i64) -> String {
    format!("refs/merge-requests/{iid}/head")
}

pub(crate) fn keep_around(sha: &str) -> String {
    format!("refs/keep-around/{sha}")
}

pub(crate) fn committer(state: &AppState) -> Identity {
    Identity { name: state.cfg.server.commit_name.clone(), email: state.cfg.server.commit_email.clone() }
}

/// A squashed merge request: its message (title and description) and author
/// (the MR's author, else `fallback`).
pub(crate) async fn squash_parts(state: &AppState, mr: &MergeRequest, fallback: &Identity) -> ApiResult<(String, Identity)> {
    let author = match mr.author_id {
        Some(id) => forgust_db::users::find(&state.db, id).await?.map(|u| identity(&u)).unwrap_or(fallback.clone()),
        None => fallback.clone(),
    };
    let msg = if mr.description.trim().is_empty() { mr.title.clone() } else { format!("{}\n\n{}", mr.title, mr.description.trim()) };
    Ok((msg, author))
}

pub(crate) fn identity(u: &User) -> Identity {
    Identity { name: if u.name.is_empty() { u.username.clone() } else { u.name.clone() }, email: u.email.clone() }
}

pub(crate) async fn branch_head(state: &AppState, project_id: i64, branch: &str) -> ApiResult<Option<String>> {
    if !forgust_storage::validate_branch(branch) {
        return Err(ApiError::bad(format!("invalid branch name `{branch}`")));
    }
    Ok(state.storage.resolve(project_id, &format!("refs/heads/{branch}")).await?)
}

/// The files where merging `theirs` into `ours` conflicts, none when it is clean. Kept by the two
/// commits: what they make together never changes.
pub(crate) async fn conflicts_between(state: &AppState, project_id: i64, ours: &str, theirs: &str) -> ApiResult<Vec<String>> {
    let key = crate::state::ResponseCache::key(project_id, "conflicts", &[ours, theirs]);
    super::graph::kept(state, key, async { Ok(state.storage.merge_tree(project_id, ours, theirs, None).await?.conflicts) }).await
}

/// Whether `descendant` has the commit `ancestor`. Kept by the two commits, as their conflicts are.
async fn descends(state: &AppState, project_id: i64, ancestor: &str, descendant: &str) -> ApiResult<bool> {
    let key = crate::state::ResponseCache::key(project_id, "descends", &[ancestor, descendant]);
    super::graph::kept(state, key, async { Ok(state.storage.is_ancestor(project_id, ancestor, descendant).await?) }).await
}

/// Keep a commit reachable so comments pointing at it survive force pushes and gc.
pub(crate) async fn pin(state: &AppState, project_id: i64, sha: &str) {
    match state.storage.update_ref(project_id, &keep_around(sha), sha, Some(ZERO_OID)).await {
        Ok(()) | Err(StorageError::RefChanged(_)) => {}
        Err(e) => tracing::warn!(project_id, sha, error = %e, "keep-around ref not written"),
    }
}

// ------------------------------------------------------------------ create and versions

pub struct CreateMr<'a> {
    pub source_branch: &'a str,
    pub target_branch: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub draft: bool,
    pub squash: bool,
    /// Stack on this open MR (the target must be its source branch).
    pub stack_on: Option<i64>,
    /// Delete the source branch when merging.
    pub remove_source_branch: bool,
    /// Made from changes gone over already (a backport, a revert, a
    /// cherry-pick): the AI does nothing by itself on it.
    pub generated: bool,
}

/// The longest title of a merge request.
pub(crate) const MAX_TITLE: usize = 255;

/// As much of a title as a new merge request takes: an edited one may be longer.
pub(crate) fn short_title(title: &str) -> &str {
    title[..title.floor_char_boundary(MAX_TITLE)].trim_end()
}

pub async fn create(state: &AppState, principal: &Principal, p: &Project, req: CreateMr<'_>) -> ApiResult<MergeRequest> {
    require_project(state, principal, ProjectAction::Push, p).await?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?.clone();
    if req.title.trim().is_empty() || req.title.len() > MAX_TITLE {
        return Err(ApiError::bad("a title of 1-255 characters is required"));
    }
    if req.source_branch == req.target_branch {
        return Err(ApiError::bad("source and target branch must differ"));
    }
    let source = branch_head(state, p.id, req.source_branch)
        .await?
        .ok_or_else(|| ApiError::bad(format!("branch `{}` does not exist", req.source_branch)))?;
    let target = branch_head(state, p.id, req.target_branch)
        .await?
        .ok_or_else(|| ApiError::bad(format!("branch `{}` does not exist", req.target_branch)))?;
    if let Some(parent) = req.stack_on {
        super::stack::precheck(state, p, parent, req.target_branch).await?;
    }
    if let Some(iid) = mrdb::open_exists(&state.db, p.id, req.source_branch, req.target_branch).await? {
        return Err(ApiError::conflict(format!("merge request !{iid} is already open for these branches")));
    }
    if state.storage.merge_base(p.id, &target, &source).await?.is_none() {
        return Err(ApiError::bad("the branches have no common history"));
    }

    let mut tx = state.db.begin().await?;
    let iid = mrdb::next_iid(&mut *tx, p.id, "merge_requests").await?;
    let id = mrdb::insert(
        &mut *tx,
        NewMergeRequest {
            project_id: p.id,
            iid,
            title: req.title.trim(),
            description: req.description,
            author_id: user.id,
            source_branch: req.source_branch,
            target_branch: req.target_branch,
            draft: req.draft || is_draft_title(req.title),
            squash: req.squash,
            remove_source_branch: req.remove_source_branch,
        },
    )
    .await?;
    tx.commit().await?;
    state.storage.update_ref(p.id, &head_ref(iid), &source, None).await?;
    add_version(state, p.id, id, iid, &target, &source, Some(user.id)).await?;

    let mut mr = mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    if let Some(parent) = req.stack_on {
        super::stack::stack_on(state, principal, p, &mr, parent).await?;
        mr = mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    }
    after_open(state, principal, p, &user, &mr).await;
    if !mr.draft && !req.generated {
        super::ai_review::on_ready(state, p, &mr, &user).await;
    }
    Ok(mr)
}

/// What follows the opening of a merge request, once it has its first version.
pub(crate) async fn after_open(state: &AppState, principal: &Principal, p: &Project, user: &User, mr: &MergeRequest) {
    audit(state, principal, "merge_request_opened", Some(("project", p.id)), json!({ "iid": mr.iid }), None).await;
    after_change(state, p, mr, "open", Some(user)).await;
    super::refs::on_write(state, p, user, mr_target(mr), &mr.description, None, false).await;
    super::notify::new_merge_request(state, p, mr, user).await;
    // a merge request pipeline, when the config has jobs for them, and when the
    // author may run pipelines on the source (a protected one has protected variables)
    if crate::ci::may_run(state, principal, p, &mr.source_branch, false).await.unwrap_or(false)
        && let Err(e) = crate::ci::on_merge_request(state, p.id, mr, user.id).await
    {
        tracing::warn!(project_id = p.id, iid = mr.iid, error = %e, "merge request pipeline not created");
    }
    super::bot::on_merge_request(state, p, mr.iid, super::bot::MrChange { labels: true, reviewers: true }).await;
}

/// GitLab's draft prefixes of a title, lowercase.
pub(crate) const DRAFT_PREFIXES: [&str; 5] = ["draft:", "[draft]", "(draft)", "wip:", "[wip]"];

pub(crate) fn is_draft_title(t: &str) -> bool {
    let t = t.trim_start().to_ascii_lowercase();
    DRAFT_PREFIXES.iter().any(|p| t.starts_with(p))
}

/// What an edit of an MR may change (absent: unchanged).
#[derive(Default)]
pub struct DetailsChange<'a> {
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    /// Absent: a new title's draft prefix decides, else unchanged.
    pub draft: Option<bool>,
    pub target_branch: Option<&'a str>,
    /// Written by a model (an applied AI description): its mentions,
    /// references and ticked boxes are not acted on, in nobody's name.
    pub from_model: bool,
}

/// Edit title, description, draft and target (the author or a Developer): a
/// new target means a new version against it; mentions in a new description
/// are announced; a pending auto-merge is checked again.
pub async fn update_details(state: &AppState, principal: &Principal, p: &Project, m: &MergeRequest, c: DetailsChange<'_>) -> ApiResult<()> {
    may_edit(state, principal, p, m).await?;
    let title = c.title.unwrap_or(&m.title).trim();
    if title.is_empty() {
        return Err(ApiError::bad("the title cannot be empty"));
    }
    let draft = c.draft.unwrap_or_else(|| if c.title.is_some() { is_draft_title(title) } else { m.draft });
    let target = c.target_branch.unwrap_or(&m.target_branch);
    let retarget = target != m.target_branch;
    if retarget && (m.state != "opened" || target == m.source_branch || branch_head(state, p.id, target).await?.is_none()) {
        return Err(ApiError::bad("invalid target branch"));
    }
    if retarget && m.stack_id.is_some() {
        return Err(ApiError::bad("the merge request is in a stack: remove it from the stack to change its target"));
    }
    let description = c.description.unwrap_or(&m.description);
    let mut tx = state.db.begin().await?;
    if retarget {
        // after any merge in progress, which may have merged it meanwhile
        mrdb::lock_state(&mut tx, m.id).await?;
        if mrdb::find(&mut *tx, p.id, m.iid).await?.is_none_or(|x| x.state != "opened") {
            return Err(ApiError::conflict("the merge request is no longer open"));
        }
    }
    mrdb::update_details(&mut *tx, m.id, title, description, draft, target).await?;
    if retarget {
        // they were for what it brought to the old target: against another, the same head may
        // bring commits nobody looked at
        mrdb::reset_approvals(&mut *tx, m.id).await?;
        let msg = format!("changed the target branch to `{target}`");
        mrdb::add_note(&mut *tx, m.id, principal.direct_user().map(|u| u.id), None, &msg, true, false, Position::default()).await?;
    }
    tx.commit().await?;
    if let Some(user) = principal.direct_user()
        && description != m.description
        && !c.from_model
    {
        super::refs::on_write(state, p, user, mr_target(m), description, Some(&m.description), false).await;
        // a ticked box (rebase, retry) in a Renovate merge request
        super::renovate::on_description_edit(state, p.id, m.author_id, user, &m.description, description).await;
    }
    if retarget {
        // its car was built for the old target's train
        if let Err(e) =
            super::merge_train::drop_mr(state, p, m.id, "removed this merge request from the merge train: its target branch changed").await
        {
            tracing::warn!(mr = m.id, error = %e, "retargeted merge request not taken off its merge train");
        }
        let head = state.storage.resolve(p.id, &head_ref(m.iid)).await?.unwrap_or_default();
        on_push(
            state,
            p.id,
            &[crate::jobs::RefUpdate { old: head.clone(), new: head, name: format!("refs/heads/{}", m.source_branch) }],
            None,
        )
        .await
        .map_err(ApiError::Internal)?;
    }
    // ready: the bot asks for its review, if it has not yet; another type in
    // the title, or the rules of another branch: it labels it again
    let bot = super::bot::MrChange { labels: title != m.title || retarget, reviewers: m.draft && !draft };
    super::bot::on_merge_request(state, p, m.iid, bot).await;
    if m.draft
        && !draft
        && m.state == "opened"
        && let Some(user) = principal.direct_user()
    {
        super::ai_review::on_ready(state, p, m, user).await;
    }
    state.events.publish(Event::MergeRequest { project_id: p.id, iid: m.iid });
    // marking ready, or a new target, may let a pending auto-merge go (or cancel it)
    super::auto_merge::poke(state, p.id, m.iid).await;
    Ok(())
}

/// How many commits a push added to a merge request, and whether it was forced. `own` are those it has
/// now: counted are the ones it had not, so none of its target's when a merge of it came along.
async fn push_size(state: &AppState, project_id: i64, before: &str, head: &str, own: &[String]) -> (usize, bool) {
    let came: HashSet<String> = match state.storage.rev_list(project_id, before, head, false).await {
        Ok(v) => v.into_iter().collect(),
        // the commit it was at is gone: all of them are new
        Err(_) => own.iter().cloned().collect(),
    };
    let forced = !state.storage.is_ancestor(project_id, before, head).await.unwrap_or(false);
    (own.iter().filter(|c| came.contains(*c)).count(), forced)
}

/// That push in words, for the activity: "pushed 2 commits", after the name of who did; a sentence
/// of its own when nobody is known to have (a mirror, a deploy key).
fn push_words((commits, forced): (usize, bool), someone: bool) -> String {
    let pushed = if forced { "force-pushed" } else { "pushed" };
    let (s, were) = if commits == 1 { ("", "was") } else { ("s", "were") };
    match (commits, someone) {
        (0, true) => "updated the branch".into(),
        (0, false) => "the branch was updated".into(),
        (n, true) => format!("{pushed} {n} commit{s}"),
        (n, false) => format!("{n} commit{s} {were} {pushed}"),
    }
}

/// Record a version for (target head, source head) unless it is the latest already; `by` pushed it,
/// when that is known.
pub(crate) async fn add_version(
    state: &AppState,
    project_id: i64,
    mr_id: i64,
    iid: i64,
    start: &str,
    head: &str,
    by: Option<i64>,
) -> ApiResult<Option<MrDiff>> {
    let base =
        state.storage.merge_base(project_id, start, head).await?.ok_or_else(|| ApiError::bad("the branches have no common history"))?;
    let own = state.storage.rev_list(project_id, &base, head, false).await?;
    let commits = own.len() as i32;
    // read before the lock, as what git says of it
    let before = mrdb::latest_diff(&state.db, mr_id).await?;
    let pushed = match &before {
        Some(d) if d.head_sha != head => Some(push_size(state, project_id, &d.head_sha, head, &own).await),
        _ => None,
    };
    let stats =
        state.storage.diff(project_id, Some(&base), head, DiffOptions { offset: 0, limit: 1, max_lines_per_file: 1, paths: None }).await?;
    let mut tx = state.db.begin().await?;
    mrdb::lock(&mut tx, mr_id).await?;
    let latest = mrdb::latest_diff(&mut *tx, mr_id).await?;
    if latest.as_ref().is_some_and(|d| d.head_sha == head && d.start_sha == start) {
        return Ok(None);
    }
    let d = mrdb::add_diff(
        &mut tx,
        mr_id,
        NewDiff {
            base_sha: &base,
            start_sha: start,
            head_sha: head,
            commits_count: commits,
            files_count: stats.total_files as i32,
            additions: stats.additions as i32,
            deletions: stats.deletions as i32,
        },
        None,
    )
    .await?;
    // against another target alone, nothing was pushed
    if let Some(prev) = &latest
        && prev.head_sha != head
    {
        // new commits invalidate approvals (documented API behavior)
        mrdb::reset_approvals(&mut *tx, mr_id).await?;
        // another version came meanwhile: what this one brought to it was not worked out
        let same = before.as_ref().is_some_and(|b| b.id == prev.id);
        let words = push_words(pushed.filter(|_| same).unwrap_or_default(), by.is_some());
        let msg = format!("{words} (version {})", d.version);
        mrdb::add_note(&mut *tx, mr_id, by, None, &msg, true, false, Position::default()).await?;
    }
    mrdb::touch(&mut *tx, mr_id).await?;
    tx.commit().await?;
    for sha in [head, start, base.as_str()] {
        pin(state, project_id, sha).await;
    }
    state.storage.update_ref(project_id, &head_ref(iid), head, None).await?;
    Ok(Some(d))
}

/// After a push (worker): new versions for MRs whose source branch moved.
/// Safe to repeat and to run late: the version is for the branch as it is now,
/// read once the merge request is known (a head read before it was opened may
/// be older than its first version), and `add_version` skips one that is
/// already the latest. `by` pushed, when that is known: said when the branch is
/// still where that push left it.
pub async fn on_push(state: &AppState, project_id: i64, updates: &[RefUpdate], by: Option<i64>) -> anyhow::Result<()> {
    let mut project: Option<forgust_db::projects::Project> = None;
    for u in updates {
        let Some(branch) = u.name.strip_prefix("refs/heads/") else { continue };
        if u.is_delete() {
            continue;
        }
        if branch_head(state, project_id, branch).await?.is_none() {
            continue;
        }
        // stacked layers above this branch: their map shows whether they need a rebase
        for above in mrdb::open_with_target(&state.db, project_id, branch).await? {
            if above.stack_id.is_some() {
                state.events.publish(Event::MergeRequest { project_id, iid: above.iid });
            }
        }
        for mr in mrdb::open_with_source(&state.db, project_id, branch).await? {
            // one merge request that cannot follow (a force push of commits with
            // no history in common with its target) leaves the others, and the
            // push's merge trains, pipelines and webhooks, to go on
            if let Err(e) = follow_push(state, project_id, &mr, &u.new, by, &mut project).await {
                tracing::warn!(project_id, mr = mr.id, error = %e, "merge request not updated after a push");
            }
        }
    }
    Ok(())
}

/// [`on_push`] for one open merge request whose source branch moved, to `pushed`.
async fn follow_push(
    state: &AppState,
    project_id: i64,
    mr: &MergeRequest,
    pushed: &str,
    by: Option<i64>,
    project: &mut Option<forgust_db::projects::Project>,
) -> anyhow::Result<()> {
    let Some(head) = branch_head(state, project_id, &mr.source_branch).await? else { return Ok(()) };
    let head = head.as_str();
    let Some(start) = branch_head(state, project_id, &mr.target_branch).await? else { return Ok(()) };
    // rebased onto the branch below by hand: its own commits start there now
    if mr.stack_id.is_some()
        && mr.stack_base_sha.as_deref() != Some(start.as_str())
        && state.storage.is_ancestor(project_id, &start, head).await?
    {
        mrdb::set_stack_base(&state.db, mr.id, &start).await?;
    }
    // somebody else may have pushed since: what is there now is not to be said this one's
    let by = by.filter(|_| head == pushed);
    let added = add_version(state, project_id, mr.id, mr.iid, &start, head, by).await;
    // new commits cancel a pending auto-merge (the check, once the version is
    // recorded, sees the new head and the reset approvals)
    super::auto_merge::poke(state, project_id, mr.iid).await;
    if let Some(d) = added? {
        state.events.publish(Event::MergeRequest { project_id, iid: mr.iid });
        // the project for the webhook: loaded once, at the first new version
        if project.is_none() {
            *project = forgust_db::projects::find(&state.db, project_id).await?;
        }
        if let Some(p) = project.as_ref() {
            super::webhooks::emit(state, p, "merge_request", merge_request_payload(state, p, mr, "update", None, Some(&d))).await;
            // other paths, another size
            super::bot::on_merge_request(state, p, mr.iid, super::bot::MrChange { labels: true, reviewers: false }).await;
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ merge status

#[derive(Debug, Serialize, ToSchema)]
pub struct RuleStatus {
    pub name: String,
    pub required: i16,
    pub min_access_level: String,
    pub given: i64,
    pub satisfied: bool,
}

/// Why a merge request cannot be merged yet: one of `blockers`, for a program to read. Its text is that one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Blocker {
    /// It is merged, or closed.
    NotOpen {
        state: String,
    },
    Draft,
    /// Another layer of its stack merges first.
    After {
        iid: i64,
    },
    /// `/hold`, by whom when they are still here.
    OnHold {
        by: Option<String>,
    },
    SourceGone {
        branch: String,
    },
    TargetGone {
        branch: String,
    },
    Conflicts,
    Approvals {
        rule: String,
        required: i16,
        given: i64,
    },
    CodeOwners {
        section: String,
        owners: Vec<String>,
    },
    ChangesRequested {
        by: String,
    },
    /// The pipelines must pass, and they say something else; none ran without a status.
    Pipeline {
        status: Option<String>,
    },
    /// New critical or high security findings nobody dismissed.
    Findings {
        count: usize,
    },
    Archived,
    PullMirror {
        url: String,
    },
    /// `scope` in words: `this project`, `the group acme`.
    QuotaReached {
        scope: String,
        used: i64,
        quota: i64,
    },
    /// The viewer may not merge: who may.
    MergeRule {
        branch: String,
        may: MayMerge,
    },
}

/// Who may merge into a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MayMerge {
    Nobody,
    Developers,
    Maintainers,
    Owners,
    /// Those with the viewer's role; not by the way they came in (a token that is no person).
    NotYou,
}

impl std::fmt::Display for Blocker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotOpen { state } => write!(f, "the merge request is {state}"),
            Self::Draft => f.write_str("the merge request is a draft"),
            Self::After { iid } => write!(f, "merge !{iid} first: a stack merges from the bottom up"),
            Self::OnHold { by } => {
                let by = by.as_ref().map(|u| format!(" by @{u}")).unwrap_or_default();
                write!(f, "the merge request was put on hold{by} (`/unhold` lifts it)")
            }
            Self::SourceGone { branch } => write!(f, "source branch `{branch}` no longer exists"),
            Self::TargetGone { branch } => write!(f, "target branch `{branch}` no longer exists"),
            Self::Conflicts => f.write_str("there are merge conflicts"),
            Self::Approvals { rule, required, given } => write!(f, "approval rule `{rule}` needs {required} approval(s), has {given}"),
            Self::CodeOwners { section, owners } => {
                let who = owners.iter().map(|o| format!("@{o}")).collect::<Vec<_>>().join(", ");
                write!(f, "{} must approve ({who})", code_owners(section))
            }
            Self::ChangesRequested { by } => write!(f, "@{by} requested changes"),
            Self::Pipeline { status: Some(s) } => write!(f, "the pipeline must succeed (it is {s})"),
            Self::Pipeline { status: None } => f.write_str("the pipeline must succeed (no pipeline ran for the latest commit)"),
            Self::Findings { count } => write!(f, "{count} new critical or high security finding(s) must be fixed or dismissed"),
            Self::Archived => f.write_str("the project is archived (read-only)"),
            Self::PullMirror { url } => write!(f, "the repository is a pull mirror of {url} (read-only)"),
            Self::QuotaReached { scope, used, quota } => {
                write!(f, "the storage quota is reached ({scope} uses {} of {})", super::quotas::bytes(*used), super::quotas::bytes(*quota))
            }
            Self::MergeRule { branch, may } => match may {
                MayMerge::Nobody => write!(f, "Nobody can merge into `{branch}`"),
                MayMerge::NotYou => write!(f, "you are not allowed to merge into `{branch}`"),
                MayMerge::Developers => write!(f, "Developers and Maintainers can merge into `{branch}`"),
                MayMerge::Maintainers => write!(f, "Maintainers can merge into `{branch}`"),
                MayMerge::Owners => write!(f, "Owners can merge into `{branch}`"),
            },
        }
    }
}

/// A section of the code owners file, as its approval is named.
fn code_owners(section: &str) -> String {
    if section.is_empty() { "Code owners".to_string() } else { format!("Code owners: {section}") }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MergeStatus {
    /// True when every check passes and the viewer may merge.
    pub can_merge: bool,
    /// Human-readable reasons it cannot be merged yet.
    pub blockers: Vec<String>,
    /// The same reasons, in the same order, for a program to read.
    pub reasons: Vec<Blocker>,
    pub conflicts: Vec<String>,
    /// The target is an ancestor of the source: fast-forward is possible.
    pub fast_forward: bool,
    pub approval_rules: Vec<RuleStatus>,
    /// How many of those asked for a review have not answered: they hold nothing back by themselves.
    pub reviews_awaited: usize,
    pub unresolved_threads: i64,
    /// Source head the status was computed for; send it back when merging.
    pub head_sha: Option<String>,
    pub target_sha: Option<String>,
    pub user_can_merge: bool,
    /// What the source head's pipelines say together (the merge request's or
    /// its branch's): every workflow's newest must pass.
    pub pipeline_status: Option<String>,
    /// The newest of them that tells it, where a link leads.
    pub pipeline_iid: Option<i64>,
    /// Those pipelines, one per workflow, by its name.
    pub pipelines: Vec<forgust_db::ci::WorkflowPipeline>,
    pub pipeline_required: bool,
    /// The project merges through merge trains.
    pub merge_trains_enabled: bool,
    /// Place on the merge train (1 merges next), when on one.
    pub train_position: Option<i64>,
    /// On a train, and the viewer may take it off: they added it, or may merge.
    pub can_leave_train: bool,
    /// The source head has no version yet (its push is still being processed):
    /// approvals are not counted until it has (they are reset then).
    #[serde(skip)]
    pub checking: bool,
}

/// Developer+ and, on a protected branch, a matching rule's merge level (or,
/// with `or_push`, its push level). Level 0 means "no one".
pub async fn branch_rights(state: &AppState, principal: &Principal, p: &Project, branch: &str, or_push: bool) -> ApiResult<bool> {
    // nothing merges into, or runs on, an archived project
    if p.archived() {
        return Ok(false);
    }
    let role = project_role(state, principal, p).await?;
    if principal.direct_user().is_none() || role.level < DEVELOPER {
        return Ok(false);
    }
    let rules = forgust_db::protected_branches::list(&state.db, p.id).await?;
    let matching = forgust_db::protected_branches::matching(&rules, branch);
    if matching.is_empty() {
        return Ok(true);
    }
    let ok = branch_allows(&matching, role.level, or_push);
    // running on it (merging says it itself, once done): below Developer, `can_project` said it
    if ok && or_push {
        past_rule(state, principal, p.id, "Push", |own| own < DEVELOPER || branch_allows(&matching, own, or_push)).await;
    }
    Ok(ok)
}

/// Whether the rules matching a branch let a role merge into it (or, with `or_push`, push to it).
pub fn branch_allows(matching: &[&forgust_db::protected_branches::ProtectedBranch], level: i16, or_push: bool) -> bool {
    let allows = |lvl: i16| lvl > 0 && level >= lvl.max(DEVELOPER);
    level >= DEVELOPER
        && (matching.is_empty() || matching.iter().any(|r| allows(r.merge_access_level) || (or_push && allows(r.push_access_level))))
}

/// Developer+ and, on a protected tag, a matching rule's level to create it.
pub async fn tag_rights(state: &AppState, principal: &Principal, p: &Project, tag: &str) -> ApiResult<bool> {
    if p.archived() {
        return Ok(false);
    }
    let role = project_role(state, principal, p).await?;
    if principal.direct_user().is_none() || role.level < DEVELOPER {
        return Ok(false);
    }
    let rules = forgust_db::protected_branches::tags(&state.db, p.id).await?;
    let allows = |level: i16| forgust_db::protected_branches::tag_refusal(&rules, tag, level).is_none();
    let ok = allows(role.level);
    if ok {
        past_rule(state, principal, p.id, "Push", |own| own < DEVELOPER || allows(own)).await;
    }
    Ok(ok)
}

/// The least role that merges into a branch, by the project's protected branches; None: nobody does.
pub fn least_to_merge(rules: &[forgust_db::protected_branches::ProtectedBranch], branch: &str) -> Option<i16> {
    let matching = forgust_db::protected_branches::matching(rules, branch);
    match matching.is_empty() {
        true => Some(DEVELOPER),
        false => forgust_db::protected_branches::least(matching.iter().map(|r| r.merge_access_level)),
    }
}

/// What the merge requests of a project are checked against, the same for all of them: read once for those of a list.
pub struct Checks<'a> {
    state: &'a AppState,
    principal: &'a Principal,
    p: &'a Project,
    /// The commit each of their branches is at, for those that are there.
    heads: HashMap<String, String>,
    role: ProjectRole,
    /// The viewer reads the internal threads.
    internal: bool,
    rules: Vec<ApprovalRule>,
    protected: Vec<ProtectedBranch>,
    settings: ProjectCiSettings,
    /// Where the project is pulled from.
    mirror: Option<String>,
    /// The quota that has no room left.
    full: Option<Room>,
}

/// What a merge asks of one merge request, and what is missing.
pub async fn merge_status(state: &AppState, principal: &Principal, p: &Project, mr: &MergeRequest) -> ApiResult<MergeStatus> {
    Checks::of(state, principal, p, [mr]).await?.status(mr).await
}

impl<'a> Checks<'a> {
    /// `of`: those whose status will be asked.
    pub async fn of(
        state: &'a AppState,
        principal: &'a Principal,
        p: &'a Project,
        of: impl IntoIterator<Item = &MergeRequest>,
    ) -> ApiResult<Checks<'a>> {
        let branches: BTreeSet<&str> = of.into_iter().flat_map(|m| [m.source_branch.as_str(), m.target_branch.as_str()]).collect();
        let refs: Vec<String> =
            branches.into_iter().filter(|b| forgust_storage::validate_branch(b)).map(|b| format!("refs/heads/{b}")).collect();
        let heads = async {
            let at = match refs.len() {
                // no name would be every ref there is
                0 => Vec::new(),
                1..=1000 => state.storage.ref_targets(p.id, &refs.iter().map(String::as_str).collect::<Vec<_>>()).await?,
                // more names than a command may be given: every branch
                _ => state.storage.ref_targets(p.id, &["refs/heads/"]).await?,
            };
            let named = |(name, oid): (String, String)| name.strip_prefix("refs/heads/").map(|b| (b.to_owned(), oid));
            Ok::<_, ApiError>(at.into_iter().filter_map(named).collect())
        };
        let internal = can_project(state, principal, ProjectAction::ReadInternal, p);
        let full = async { Ok(super::quotas::room(state, p.id).await?.filter(Room::full)) };
        let kept = async {
            Ok(tokio::try_join!(
                mrdb::rules(&state.db, p.id),
                forgust_db::protected_branches::list(&state.db, p.id),
                forgust_db::ci::settings(&state.db, p.id),
                forgust_db::project_mirrors::pulled_from(&state.db, p.id)
            )?)
        };
        let (heads, role, internal, full, (rules, protected, settings, mirror)) =
            tokio::try_join!(heads, project_role(state, principal, p), internal, full, kept)?;
        Ok(Checks { state, principal, p, heads, role, internal, rules, protected, settings, mirror, full })
    }

    /// Whether the viewer may merge into `branch` ([`branch_rights`]).
    fn may_merge_into(&self, branch: &str) -> bool {
        let matching = forgust_db::protected_branches::matching(&self.protected, branch);
        !self.p.archived() && self.principal.direct_user().is_some() && branch_allows(&matching, self.role.level, false)
    }

    /// For one who may not merge into `branch`: who may, the rule of the protected branches' settings
    /// ("Maintainers can merge into `main`") rather than a refusal.
    fn merge_rule(&self, branch: &str) -> Blocker {
        let may = match least_to_merge(&self.protected, branch) {
            None => MayMerge::Nobody,
            // the role is enough, not the way in (a token that is no person)
            Some(l) if self.role.level >= l => MayMerge::NotYou,
            Some(l) if l <= DEVELOPER => MayMerge::Developers,
            Some(l) if l <= MAINTAINER => MayMerge::Maintainers,
            Some(_) => MayMerge::Owners,
        };
        Blocker::MergeRule { branch: branch.to_string(), may }
    }

    pub async fn status(&self, mr: &MergeRequest) -> ApiResult<MergeStatus> {
        let (state, p) = (self.state, self.p);
        let mut reasons = Vec::new();
        let mut conflicts = Vec::new();
        let mut fast_forward = false;
        let head = self.heads.get(&mr.source_branch).cloned();
        let target = self.heads.get(&mr.target_branch).cloned();
        if mr.state != "opened" {
            reasons.push(Blocker::NotOpen { state: mr.state.clone() });
        }
        if mr.draft {
            reasons.push(Blocker::Draft);
        }
        if let Some(iid) = super::stack::merges_after(state, mr).await? {
            reasons.push(Blocker::After { iid });
        }
        // `/hold` (ADR-0026); an instance without the bot has nobody to `/unhold`
        if state.cfg.bot.enabled
            && let Some(by) = forgust_db::bot::held_by(&state.db, mr.id).await?
        {
            reasons.push(Blocker::OnHold { by });
        }
        match (&head, &target) {
            (None, _) => reasons.push(Blocker::SourceGone { branch: mr.source_branch.clone() }),
            (_, None) => reasons.push(Blocker::TargetGone { branch: mr.target_branch.clone() }),
            (Some(h), Some(t)) => {
                fast_forward = descends(state, p.id, t, h).await?;
                if !fast_forward {
                    conflicts = conflicts_between(state, p.id, t, h).await?;
                    if !conflicts.is_empty() {
                        reasons.push(Blocker::Conflicts);
                    }
                }
            }
        }
        // approvals are for the latest version: commits the push worker has not
        // recorded yet reset them once it does, so they do not count for these
        // (merging records them first: see `merge`)
        let checking = match &head {
            Some(h) if mr.state == "opened" => mrdb::latest_diff(&state.db, mr.id).await?.is_none_or(|d| d.head_sha != *h),
            _ => false,
        };
        let approvals = if checking { Vec::new() } else { mrdb::approvals(&state.db, mr.id, p.id).await? };
        let mut approval_rules = Vec::new();
        for r in &self.rules {
            let given = approvals.iter().filter(|a| a.access_level >= r.min_access_level).count() as i64;
            let satisfied = given >= r.approvals_required as i64;
            if !satisfied {
                reasons.push(Blocker::Approvals { rule: r.name.clone(), required: r.approvals_required, given });
            }
            approval_rules.push(RuleStatus {
                name: r.name.clone(),
                required: r.approvals_required,
                min_access_level: forgust_db::access::name(r.min_access_level).into(),
                given,
                satisfied,
            });
        }
        // code owners, when the target branch requires their approval
        if forgust_db::protected_branches::matching(&self.protected, &mr.target_branch).iter().any(|r| r.code_owner_approval_required) {
            for s in super::codeowners::for_merge_request(state, p, mr).await?.sections.into_iter().filter(|s| !s.optional) {
                // their approvals too are for the latest version
                let satisfied = s.satisfied && !checking;
                if !satisfied {
                    reasons.push(Blocker::CodeOwners { section: s.name.clone(), owners: s.owners.clone() });
                }
                approval_rules.push(RuleStatus {
                    name: code_owners(&s.name),
                    required: s.approvals_required as i16,
                    min_access_level: "code owner".into(),
                    given: if checking { 0 } else { s.approved_by.len() as i64 },
                    satisfied,
                });
            }
        }
        let mut reviews_awaited = 0;
        for (_, r) in forgust_db::people::mr_reviewers(&state.db, &[mr.id]).await? {
            reviews_awaited += usize::from(r.state == "unreviewed");
            if r.changes_pending {
                reasons.push(Blocker::ChangesRequested { by: r.user.username });
            }
        }
        let unresolved_threads = mrdb::unresolved_threads(&state.db, mr.id, self.internal).await?;
        // "pipelines must succeed": the newest of each workflow for the source head
        let car = forgust_db::merge_trains::of_mr(&state.db, mr.id).await?;
        let pipelines = match (&car, &head) {
            // on a merge train, the train's pipelines are those that count
            (Some(car), _) if car.pipeline_id.is_some() => forgust_db::merge_trains::car_pipelines(&state.db, car).await?,
            (_, Some(h)) => forgust_db::ci::ci_for_merge_request(&state.db, p.id, h, mr.id).await?.map(|c| c.pipelines).unwrap_or_default(),
            _ => vec![],
        };
        let (pipeline_iid, pipeline_status) = forgust_db::ci::told(pipelines.iter().map(|p| (p.iid, p.id, p.status.as_str()))).unzip();
        let settings = &self.settings;
        if settings.only_merge_if_pipeline_succeeds && pipeline_status != Some("success") {
            reasons.push(Blocker::Pipeline { status: pipeline_status.map(str::to_owned) });
        }
        // No new critical or high security finding left undismissed
        if settings.block_new_security_findings && mr.state == "opened" {
            let found = super::security::for_merge_request(state, p, mr).await.map_err(ApiError::Internal)?;
            let count = found.blocking();
            if count > 0 {
                reasons.push(Blocker::Findings { count });
            }
        }
        if p.archived() {
            reasons.push(Blocker::Archived);
        }
        if let Some(url) = &self.mirror {
            reasons.push(Blocker::PullMirror { url: url.clone() });
        }
        // a merge writes a commit (and a rebase, every commit of the source again)
        if let Some(r) = &self.full {
            reasons.push(Blocker::QuotaReached { scope: r.scope.clone(), used: r.used, quota: r.quota });
        }
        let user_can_merge = self.may_merge_into(&mr.target_branch);
        // an archived project already says it is read-only
        if !user_can_merge && !p.archived() {
            reasons.push(self.merge_rule(&mr.target_branch));
        }
        let train_position = match &car {
            Some(car) => forgust_db::merge_trains::cars(&state.db, p.id, Some(&car.target_branch))
                .await?
                .iter()
                .position(|c| c.id == car.id)
                .map(|i| i as i64 + 1),
            None => None,
        };
        let can_leave_train = !p.archived()
            && car.as_ref().is_some_and(|c| self.principal.direct_user().is_some_and(|u| user_can_merge || c.user_id == Some(u.id)));
        Ok(MergeStatus {
            can_merge: reasons.is_empty(),
            blockers: reasons.iter().map(ToString::to_string).collect(),
            reasons,
            pipeline_status: pipeline_status.map(str::to_owned),
            pipeline_iid,
            pipelines,
            pipeline_required: settings.only_merge_if_pipeline_succeeds,
            merge_trains_enabled: settings.merge_trains_enabled,
            train_position,
            can_leave_train,
            checking,
            conflicts,
            fast_forward,
            approval_rules,
            reviews_awaited,
            unresolved_threads,
            head_sha: head,
            target_sha: target,
            user_can_merge,
        })
    }
}

// ------------------------------------------------------------------ merge

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    /// A merge commit with both parents.
    Merge,
    /// All changes as one commit on the target.
    Squash,
    /// Move the target to the source head (only when possible).
    FastForward,
    /// Replay the source commits onto the target, then fast-forward.
    Rebase,
}

pub struct MergeOptions<'a> {
    pub method: MergeMethod,
    /// The source head the user reviewed; refuse when the branch moved since.
    pub expected_head: Option<&'a str>,
    pub remove_source_branch: bool,
    pub message: Option<&'a str>,
    /// A merge train's tested commit and the target it was built on: the
    /// target moves to exactly that commit.
    pub train: Option<(&'a str, &'a str)>,
}

/// Merged beside the train, it would land untested with what is ahead.
pub(super) fn use_the_train() -> ApiError {
    ApiError::conflict("this project merges through merge trains: add the merge request to the train")
}

pub async fn merge(
    state: &AppState,
    principal: &Principal,
    p: &Project,
    mr: &MergeRequest,
    opts: MergeOptions<'_>,
) -> ApiResult<MergeRequest> {
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?.clone();
    // commits the push worker has not recorded yet (it lags, or its job was
    // lost): record them now, as it will, so the approvals they reset do not
    // count for them and the version merged is one the page can show
    if mr.state == "opened"
        && let Some(h) = branch_head(state, p.id, &mr.source_branch).await?
        && mrdb::latest_diff(&state.db, mr.id).await?.is_none_or(|d| d.head_sha != h)
        && branch_rights(state, principal, p, &mr.target_branch, false).await?
    {
        let update = RefUpdate { old: h.clone(), new: h, name: format!("refs/heads/{}", mr.source_branch) };
        if let Err(e) = on_push(state, p.id, &[update], None).await {
            // still unrecorded: the status below does not count the approvals
            tracing::warn!(mr = mr.id, error = %e, "merge: the source's new commits not recorded");
        }
    }
    // on the target already: a train's merge that failed before it was
    // recorded. Only the record is left to make, whatever changed since
    let landed = match opts.train {
        Some((train, _)) => match branch_head(state, p.id, &mr.target_branch).await? {
            Some(target) => state.storage.is_ancestor(p.id, train, &target).await?,
            None => false,
        },
        None => false,
    };
    let status = merge_status(state, principal, p, mr).await?;
    if !status.can_merge && !landed {
        return Err(ApiError::conflict(status.blockers.join("; ")));
    }
    // merged beside the train, it would land untested with what is ahead
    if status.merge_trains_enabled && opts.train.is_none() {
        return Err(use_the_train());
    }
    let head = match opts.expected_head {
        Some(h) if landed => h.to_owned(),
        _ => status.head_sha.clone().ok_or(ApiError::NotFound)?,
    };
    if opts.expected_head.is_some_and(|e| e != head) {
        return Err(ApiError::conflict("the source branch changed since you loaded the page; review the new changes first"));
    }

    // a merge is a push to the target: share the repo lock with pushes
    let _lock = state.repo_locks.get(p.id).read_owned().await;
    // one state change at a time: a double click, or auto-merge racing a manual
    // merge, must not merge twice, nor a close land in the middle of a merge
    let mut guard = state.db.begin().await?;
    mrdb::lock_state(&mut guard, mr.id).await?;
    // and one merge at a time in a stack: it moves the layers above
    if let Some(stack) = mr.stack_id {
        mrdb::lock_stack(&mut guard, stack).await?;
    }
    let current = mrdb::find(&state.db, p.id, mr.iid).await?.ok_or(ApiError::NotFound)?;
    if current.state != "opened" {
        return Err(ApiError::conflict(format!("the merge request is already {}", current.state)));
    }
    if current.source_branch != mr.source_branch || current.target_branch != mr.target_branch {
        return Err(ApiError::conflict("the merge request's branches changed meanwhile: look at it again"));
    }
    // the source may have moved between the status check and the lock
    if !landed && branch_head(state, p.id, &mr.source_branch).await?.as_deref() != Some(head.as_str()) {
        return Err(ApiError::conflict("the source branch changed while merging; review the new changes first"));
    }
    let mut target_old = branch_head(state, p.id, &mr.target_branch).await?.ok_or(ApiError::NotFound)?;
    let author = identity(&user);
    let bot = committer(state);
    let target_ref = format!("refs/heads/{}", mr.target_branch);
    let default_msg =
        format!("Merge branch '{}' into '{}'\n\n{}\n\nSee merge request !{}", mr.source_branch, mr.target_branch, mr.title, mr.iid);

    // set when a rebase-merge rewrites the source branch
    let mut source_rewrite: Option<RefUpdate> = None;
    let new_target = if let Some((train, base)) = opts.train {
        if landed {
            // the push to follow up is the one that moved it
            target_old = base.to_string();
        } else if target_old != base {
            return Err(ApiError::conflict("the target branch moved: the merge train is rebuilt"));
        }
        train.to_string()
    } else {
        match opts.method {
            MergeMethod::Merge => {
                let m = state.storage.merge_tree(p.id, &target_old, &head, None).await?;
                if !m.clean() {
                    return Err(ApiError::conflict(format!("merge conflicts in {}", m.conflicts.join(", "))));
                }
                let msg = opts.message.unwrap_or(&default_msg);
                state.storage.commit_tree(p.id, &m.tree, &[target_old.clone(), head.clone()], msg, &author, &bot).await?
            }
            MergeMethod::Squash => {
                let m = state.storage.merge_tree(p.id, &target_old, &head, None).await?;
                if !m.clean() {
                    return Err(ApiError::conflict(format!("merge conflicts in {}", m.conflicts.join(", "))));
                }
                let (squash_msg, mr_author) = squash_parts(state, mr, &author).await?;
                let msg = opts.message.unwrap_or(&squash_msg);
                state.storage.commit_tree(p.id, &m.tree, std::slice::from_ref(&target_old), msg, &mr_author, &bot).await?
            }
            MergeMethod::FastForward => {
                if !state.storage.is_ancestor(p.id, &target_old, &head).await? {
                    return Err(ApiError::conflict("fast-forward is not possible: rebase the source branch first"));
                }
                head.clone()
            }
            MergeMethod::Rebase => {
                if state.storage.is_ancestor(p.id, &target_old, &head).await? {
                    head.clone()
                } else {
                    let upstream =
                        state.storage.merge_base(p.id, &target_old, &head).await?.ok_or_else(|| ApiError::bad("no common history"))?;
                    // replay what was checked under the lock (the MR head ref only
                    // moves when the push worker runs, so it can lag)
                    let rebased = state.storage.rebase(p.id, &target_old, &upstream, &head, &bot).await.map_err(conflict_error)?;
                    may_rewrite(state, principal, p, &mr.source_branch, &head, &rebased).await?;
                    // the source branch follows its rebased commits (CAS on what we reviewed)
                    let source_ref = format!("refs/heads/{}", mr.source_branch);
                    state.storage.update_ref(p.id, &source_ref, &rebased, Some(&head)).await.map_err(conflict_error)?;
                    source_rewrite = Some(RefUpdate { old: head.clone(), new: rebased.clone(), name: source_ref });
                    rebased
                }
            }
        }
    };

    if !landed && let Err(e) = state.storage.update_ref(p.id, &target_ref, &new_target, Some(&target_old)).await {
        // the source was rewritten all the same: it gets a push's follow-up (a
        // version, its pipeline), or the merge request would show the old commits
        follow_up(state, p, principal, source_rewrite.into_iter().collect()).await?;
        return Err(conflict_error(e));
    }
    pin(state, p.id, &head).await;
    // the next layer of a stack now targets the trunk (ADR-0019)
    let next = super::stack::after_merge(state, principal, p, mr, &head, &new_target).await;
    // a rebase-merge rewrote the source, and a stack's layers moved: those are pushes too
    let mut moved: Vec<RefUpdate> = source_rewrite.into_iter().collect();
    if let Some((_, ups, _)) = &next {
        moved.extend(ups.iter().cloned());
    }
    let pushed = RefUpdate { old: target_old, new: new_target.clone(), name: target_ref };
    let recorded = record_merge(state, principal, p, mr, guard, pushed, &moved, next.as_ref().map(|(n, _, _)| n.id), &opts, &head).await;
    let delete = match recorded {
        Ok(d) => d,
        Err(e) => {
            // those moved all the same; a merge tried again finds nothing to move
            if let Err(e) = follow_up(state, p, principal, moved).await {
                tracing::warn!(mr = mr.id, error = %e, "merge: moved branches not followed up");
            }
            return Err(e);
        }
    };
    // once the merge is recorded: one that failed can still be tried again
    if delete {
        let source_ref = format!("refs/heads/{}", mr.source_branch);
        let deleted = match branch_head(state, p.id, &mr.source_branch).await {
            Ok(Some(cur)) if state.storage.delete_ref(p.id, &source_ref, Some(&cur)).await.is_ok() => {
                vec![RefUpdate { old: cur, new: ZERO_OID.into(), name: source_ref }]
            }
            // still there: what moved it is followed up after all
            _ => moved.into_iter().filter(|u| u.name == source_ref).collect(),
        };
        if let Err(e) = follow_up(state, p, principal, deleted).await {
            tracing::warn!(mr = mr.id, error = %e, "merge: the source branch's end not followed up");
        }
    }

    let merged = mrdb::find(&state.db, p.id, mr.iid).await?.ok_or(ApiError::NotFound)?;
    if let Some((n, _, n_head)) = &next {
        if let Err(e) = add_version(state, p.id, n.id, n.iid, &new_target, n_head, None).await {
            tracing::warn!(iid = n.iid, error = %e, "stack: no new version after retarget");
        }
        state.events.publish(Event::MergeRequest { project_id: p.id, iid: n.iid });
        // the next layer may have been waiting for this one to auto-merge
        super::auto_merge::poke(state, p.id, n.iid).await;
    }
    // merged already: rules that can't be read must not fail it
    if principal.is_admin()
        && let Ok(rules) = forgust_db::protected_branches::list(&state.db, p.id).await
    {
        let matching = forgust_db::protected_branches::matching(&rules, &mr.target_branch);
        past_rule(state, principal, p.id, "Merge", |own| branch_allows(&matching, own, false)).await;
    }
    audit(
        state,
        principal,
        "merge_request_merged",
        Some(("project", p.id)),
        json!({ "iid": mr.iid, "method": opts.method, "sha": new_target }),
        None,
    )
    .await;
    after_change(state, p, &merged, "merge", Some(&user)).await;
    done(state, user.id, p, mr).await;
    super::refs::close_issues(state, p, &user, mr.iid, &mr.target_branch, &mr.description).await;
    Ok(merged)
}

/// Record that `mr` landed, by the push `pushed` of its target, in the
/// transaction `tx` that holds the state lock (a second one would take another
/// connection for the whole merge): committed, the next state change may look.
/// Whether its source branch is to be deleted.
#[expect(clippy::too_many_arguments)]
async fn record_merge(
    state: &AppState,
    principal: &Principal,
    p: &Project,
    mr: &MergeRequest,
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    pushed: RefUpdate,
    moved: &[RefUpdate],
    next: Option<i64>,
    opts: &MergeOptions<'_>,
    head: &str,
) -> ApiResult<bool> {
    let user = principal.direct_user().map(|u| u.id).ok_or(ApiError::Unauthorized)?;
    let source_ref = format!("refs/heads/{}", mr.source_branch);
    // a branch other open MRs still target stays (they would lose their base),
    // so does the default one (a merge request from it into another), and one
    // with commits that did not land
    let source = branch_head(state, p.id, &mr.source_branch).await?;
    let landed = |s: &String| s == head || moved.iter().any(|u| u.name == source_ref && u.new == *s);
    let delete = opts.remove_source_branch
        && source.as_ref().is_some_and(landed)
        && p.default_branch.as_deref() != Some(mr.source_branch.as_str())
        && !mrdb::open_with_target(&state.db, p.id, &mr.source_branch).await?.iter().any(|o| Some(o.id) != next && o.id != mr.id)
        && !forgust_db::protected_branches::list(&state.db, p.id).await?.iter().any(|r| r.matches(&mr.source_branch));
    mrdb::set_merged(&mut *tx, mr.id, &pushed.old, &pushed.new, user).await?;
    let body = format!("merged into `{}` ({})", mr.target_branch, &pushed.new[..8]);
    mrdb::add_note(&mut *tx, mr.id, Some(user), None, &body, true, false, Position::default()).await?;
    let mut updates = vec![pushed];
    // about to go: a rewrite of the source is no push to follow up
    updates.extend(moved.iter().filter(|u| !(delete && u.name == source_ref)).cloned());
    // same follow-up a push gets (events, default branch, maintenance, webhooks)
    state.jobs.enqueue(&mut tx, PostReceive::pushed(p.id, updates, principal.encode()).request()).await?;
    // the backports asked for meanwhile
    if state.cfg.bot.enabled {
        state.jobs.enqueue(&mut tx, super::bot::backports::Backport { project_id: p.id, iid: mr.iid }.request()).await?;
    }
    tx.commit().await?;
    Ok(delete)
}

/// What a push gets (events, versions, pipelines, webhooks), for refs moved here.
async fn follow_up(state: &AppState, p: &Project, principal: &Principal, updates: Vec<RefUpdate>) -> ApiResult<()> {
    if updates.is_empty() {
        return Ok(());
    }
    let mut conn = state.db.acquire().await?;
    state.jobs.enqueue(&mut conn, PostReceive::pushed(p.id, updates, principal.encode()).request()).await?;
    Ok(())
}

/// A line of the merge request's activity.
pub(crate) async fn activity(state: &AppState, m: &MergeRequest, author: Option<i64>, text: &str) {
    let r: anyhow::Result<()> = async {
        mrdb::add_note(&state.db, m.id, author, None, text, true, false, Position::default()).await?;
        mrdb::touch(&state.db, m.id).await?;
        Ok(())
    }
    .await;
    if let Err(e) = r {
        tracing::warn!(mr = m.id, error = %e, "activity note not added");
    }
    state.events.publish(Event::MergeRequest { project_id: m.project_id, iid: m.iid });
}

pub(crate) fn conflict_error(e: StorageError) -> ApiError {
    match e {
        StorageError::Conflict(paths) => ApiError::conflict(format!("conflicts while rebasing: {}", paths.join(", "))),
        StorageError::RefChanged(r) => ApiError::conflict(format!("{r} moved during the merge; try again")),
        other => other.into(),
    }
}

/// Moving `branch` from `old` to `new` without a fast-forward is a force push:
/// the protected-branch rules a `git push --force` meets apply (server-side
/// ref updates skip the pre-receive hook).
pub(crate) async fn may_rewrite(state: &AppState, principal: &Principal, p: &Project, branch: &str, old: &str, new: &str) -> ApiResult<()> {
    let u = crate::hooks::HookUpdate { old: old.into(), new: new.into(), name: format!("refs/heads/{branch}"), force: true };
    let r = crate::hooks::check_push(state, principal, p.id, &[u], None).await?;
    if r.allowed { Ok(()) } else { Err(ApiError::forbidden(r.message)) }
}

/// Rebase the source branch onto the target without merging.
pub async fn rebase_source(state: &AppState, principal: &Principal, p: &Project, mr: &MergeRequest) -> ApiResult<String> {
    crate::services::repo_mirrors::require_write(state, principal, p).await?;
    if mr.state != "opened" {
        return Err(ApiError::conflict("only open merge requests can be rebased"));
    }
    super::quotas::check_write(state, p.id, 0).await?;
    let _lock = state.repo_locks.get(p.id).read_owned().await;
    let head = branch_head(state, p.id, &mr.source_branch).await?.ok_or(ApiError::NotFound)?;
    let target = branch_head(state, p.id, &mr.target_branch).await?.ok_or(ApiError::NotFound)?;
    if state.storage.is_ancestor(p.id, &target, &head).await? {
        return Ok(head);
    }
    let upstream = state.storage.merge_base(p.id, &target, &head).await?.ok_or_else(|| ApiError::bad("no common history"))?;
    let rebased = state.storage.rebase(p.id, &target, &upstream, &head, &committer(state)).await.map_err(conflict_error)?;
    may_rewrite(state, principal, p, &mr.source_branch, &head, &rebased).await?;
    let source_ref = format!("refs/heads/{}", mr.source_branch);
    state.storage.update_ref(p.id, &source_ref, &rebased, Some(&head)).await.map_err(conflict_error)?;
    let mut tx = state.db.begin().await?;
    state
        .jobs
        .enqueue(
            &mut tx,
            PostReceive::pushed(p.id, vec![RefUpdate { old: head, new: rebased.clone(), name: source_ref }], principal.encode()).request(),
        )
        .await?;
    tx.commit().await?;
    Ok(rebased)
}

pub async fn set_open(state: &AppState, principal: &Principal, p: &Project, mr: &MergeRequest, open: bool) -> ApiResult<MergeRequest> {
    may_edit(state, principal, p, mr).await?;
    match (mr.state.as_str(), open) {
        ("merged", _) => return Err(ApiError::conflict("the merge request is already merged")),
        ("opened", true) | ("closed", false) => return Ok(mr.clone()),
        _ => {}
    }
    if open && mrdb::open_exists(&state.db, p.id, &mr.source_branch, &mr.target_branch).await?.is_some() {
        return Err(ApiError::conflict("another merge request is open for these branches"));
    }
    let user = principal.direct_user().map(|u| u.id);
    let mut tx = state.db.begin().await?;
    // after any merge in progress: it may have merged it meanwhile
    mrdb::lock_state(&mut tx, mr.id).await?;
    let current = mrdb::find(&mut *tx, p.id, mr.iid).await?.ok_or(ApiError::NotFound)?;
    if current.state == "merged" {
        return Err(ApiError::conflict("the merge request is already merged"));
    }
    if current.state == if open { "opened" } else { "closed" } {
        return Ok(current);
    }
    if !open {
        // it and the layers above leave the stack (while it is still part of it)
        super::stack::detach(state, p, &current, user).await?;
    }
    mrdb::set_state(&mut *tx, mr.id, if open { "opened" } else { "closed" }).await?;
    mrdb::add_note(&mut *tx, mr.id, user, None, if open { "reopened" } else { "closed" }, true, false, Position::default()).await?;
    tx.commit().await?;
    if open {
        // commits pushed while it was closed were never recorded (pushes skip
        // closed MRs): a version for them, which also resets the approvals
        if let (Some(start), Some(head)) =
            (branch_head(state, p.id, &mr.target_branch).await?, branch_head(state, p.id, &mr.source_branch).await?)
            && let Err(e) = add_version(state, p.id, mr.id, mr.iid, &start, &head, None).await
        {
            tracing::warn!(mr = mr.id, error = %e, "reopened merge request: no version for its current head");
        }
        // as at the merge request's opening: only for who may run its source branch's pipelines
        if let Some(u) = user
            && crate::ci::may_run(state, principal, p, &mr.source_branch, false).await.unwrap_or(false)
            && let Err(e) = crate::ci::on_merge_request_reopened(state, p.id, mr, u).await
        {
            tracing::warn!(mr = mr.id, error = %e, "reopened merge request: its workflows not started");
        }
    } else if let Err(e) =
        super::merge_train::drop_mr(state, p, mr.id, "removed this merge request from the merge train: it was closed").await
    {
        tracing::warn!(mr = mr.id, error = %e, "closed merge request not taken off its merge train");
    }
    let mr = mrdb::find(&state.db, p.id, mr.iid).await?.ok_or(ApiError::NotFound)?;
    after_change(state, p, &mr, if open { "reopen" } else { "close" }, principal.direct_user()).await;
    Ok(mr)
}

/// Replace an MR's labels (Developer+), leaving a system note for the change.
pub async fn set_labels(
    state: &AppState,
    principal: &Principal,
    p: &Project,
    m: &MergeRequest,
    names: &[String],
) -> ApiResult<Vec<forgust_db::issues::Label>> {
    use forgust_db::issues as idb;
    require_project(state, principal, ProjectAction::Push, p).await?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    let labels = super::issues::resolve_labels(state, p.id, names).await?;
    let before: Vec<idb::Label> = idb::labels_of_mrs(&state.db, &[m.id]).await?.into_iter().map(|(_, l)| l).collect();
    let added: Vec<&str> = labels.iter().filter(|l| !before.iter().any(|b| b.id == l.id)).map(|l| l.name.as_str()).collect();
    let removed: Vec<&str> = before.iter().filter(|b| !labels.iter().any(|l| l.id == b.id)).map(|l| l.name.as_str()).collect();
    let mut tx = state.db.begin().await?;
    idb::set_mr_labels(&mut tx, m.id, &labels.iter().map(|l| l.id).collect::<Vec<_>>()).await?;
    if let Some(text) = super::issues::label_change(&added, &removed) {
        mrdb::add_note(&mut *tx, m.id, Some(user.id), None, &text, true, false, Position::default()).await?;
        mrdb::touch(&mut *tx, m.id).await?;
    }
    tx.commit().await?;
    state.events.publish(Event::MergeRequest { project_id: p.id, iid: m.iid });
    super::bot::backports::on_labels(state, principal, p, m, &added, &removed).await;
    Ok(labels)
}

/// Add labels of the project's to those it has, whatever else changes them
/// meanwhile. Whether `principal` may is the caller's to know: the AI bot, a
/// Reporter, does where the project chose so.
pub(super) async fn add_labels(state: &AppState, principal: &Principal, p: &Project, m: &MergeRequest, names: &[String]) -> ApiResult<()> {
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    let mut tx = state.db.begin().await?;
    let added = forgust_db::issues::add_mr_labels(&mut *tx, p.id, m.id, names).await?;
    let added: Vec<&str> = added.iter().map(String::as_str).collect();
    if let Some(text) = super::issues::label_change(&added, &[]) {
        mrdb::add_note(&mut *tx, m.id, Some(user.id), None, &text, true, false, Position::default()).await?;
        mrdb::touch(&mut *tx, m.id).await?;
    }
    tx.commit().await?;
    state.events.publish(Event::MergeRequest { project_id: p.id, iid: m.iid });
    super::bot::backports::on_labels(state, principal, p, m, &added, &[]).await;
    Ok(())
}

/// The author or a Developer+ may edit, close and reopen.
pub async fn may_edit(state: &AppState, principal: &Principal, p: &Project, mr: &MergeRequest) -> ApiResult<()> {
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    if mr.author_id == Some(user.id) {
        // its author, while they can still see code (not once demoted to Guest)
        require_project(state, principal, ProjectAction::ReadCode, p).await?;
        return crate::auth::authz::writable(p);
    }
    require_project(state, principal, ProjectAction::Push, p).await
}

pub async fn approve(state: &AppState, principal: &Principal, p: &Project, mr: &MergeRequest, approve: bool) -> ApiResult<()> {
    crate::auth::authz::writable(p)?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    // an AI review is advice, never an approval
    if user.user_type == super::ai_review::BOT_TYPE {
        return Err(ApiError::forbidden("the AI review bot cannot approve"));
    }
    let role = project_role(state, principal, p).await?;
    if role.level < forgust_db::access::REPORTER {
        return Err(ApiError::forbidden("approving needs at least the Reporter role"));
    }
    if mr.author_id == Some(user.id) && approve {
        return Err(ApiError::forbidden("authors cannot approve their own merge request"));
    }
    if mr.state != "opened" {
        return Err(ApiError::conflict("only open merge requests can be approved"));
    }
    past_role(state, principal, p.id, "Review", forgust_db::access::REPORTER).await;
    if approve {
        let new = mrdb::approve(&state.db, mr.id, user.id).await?;
        super::people::reviewed(state, mr, user.id, super::people::ReviewAction::Approved).await;
        done(state, user.id, p, mr).await;
        // (approving again says nothing new)
        if new {
            super::notify::approved(state, p, mr, user).await;
        }
    } else {
        mrdb::unapprove(&state.db, mr.id, user.id).await?;
        super::people::reviewed(state, mr, user.id, super::people::ReviewAction::Unapproved).await;
    }
    mrdb::add_note(
        &state.db,
        mr.id,
        Some(user.id),
        None,
        if approve { "approved" } else { "revoked approval" },
        true,
        false,
        Position::default(),
    )
    .await?;
    state.events.publish(Event::MergeRequest { project_id: p.id, iid: mr.iid });
    super::auto_merge::poke(state, p.id, mr.iid).await;
    Ok(())
}

// ------------------------------------------------------------------ notes

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewPosition {
    /// Version the comment was written on (defaults to the latest).
    pub version: Option<i32>,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub old_line: Option<i32>,
    pub new_line: Option<i32>,
    /// A comment on several lines: the first of them (on either side).
    pub start_old_line: Option<i32>,
    pub start_new_line: Option<i32>,
}

/// A comment, a reply (`parent_id`) or a comment on a line (`position`); an
/// `internal` one is for the project's Reporters and up (a reply to an internal
/// comment is internal too).
#[expect(clippy::too_many_arguments)]
pub async fn add_note(
    state: &AppState,
    principal: &Principal,
    p: &Project,
    mr: &MergeRequest,
    body: &str,
    parent_id: Option<i64>,
    position: Option<NewPosition>,
    internal: bool,
) -> ApiResult<Note> {
    require_project(state, principal, ProjectAction::ReadCode, p).await?;
    crate::auth::authz::writable(p)?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?.clone();
    if body.trim().is_empty() || body.len() > 100_000 {
        return Err(ApiError::bad("a comment of 1-100,000 characters is required"));
    }
    let members = can_project(state, principal, ProjectAction::ReadInternal, p).await?;
    let mut internal = internal;
    if let Some(pid) = parent_id {
        let parent = mrdb::note(&state.db, mr.id, pid).await?.filter(|n| members || !n.internal).ok_or(ApiError::NotFound)?;
        // a reply is as internal as its thread: an internal one in a public
        // thread would read as public to everyone around it
        if internal && !parent.internal {
            return Err(ApiError::bad("a reply in a public thread cannot be internal: start an internal thread"));
        }
        internal = parent.internal;
        if parent.parent_id.is_some() || parent.system {
            return Err(ApiError::bad("replies go to the first comment of a thread"));
        }
        if position.is_some() {
            return Err(ApiError::bad("replies take the position of their thread"));
        }
    }
    let diffs = mrdb::diffs(&state.db, mr.id).await?;
    let mut pos = Position::default();
    let (diff, old_path, new_path);
    if let Some(np) = &position {
        diff = match np.version {
            Some(v) => diffs.iter().find(|d| d.version == v).ok_or_else(|| ApiError::bad("unknown version"))?,
            None => diffs.first().ok_or_else(|| ApiError::bad("no version yet"))?,
        };
        if np.old_line.is_none() && np.new_line.is_none() {
            return Err(ApiError::bad("a position needs old_line or new_line"));
        }
        if [np.old_line, np.new_line].into_iter().flatten().any(|l| l < 1) {
            return Err(ApiError::bad("lines are numbered from 1"));
        }
        // a range starts on or before the line it ends on, and is not huge
        let before = |start: Option<i32>, end: Option<i32>| match (start, end) {
            (Some(s), Some(e)) => s >= 1 && s <= e && e - s < 1000,
            (Some(_), None) => true,
            _ => true,
        };
        if np.start_old_line.is_some_and(|s| s < 1)
            || np.start_new_line.is_some_and(|s| s < 1)
            || !before(np.start_old_line, np.old_line)
            || !before(np.start_new_line, np.new_line)
        {
            return Err(ApiError::bad("a line range must start before it ends"));
        }
        old_path = np.old_path.clone().or(np.new_path.clone());
        new_path = np.new_path.clone().or(np.old_path.clone());
        let file = old_path.as_deref().or(new_path.as_deref()).ok_or_else(|| ApiError::bad("a position needs a path"))?;
        if !forgust_storage::validate_path(file) {
            return Err(ApiError::bad("bad path"));
        }
        pos = Position {
            diff_id: Some(diff.id),
            base_sha: Some(&diff.base_sha),
            start_sha: Some(&diff.start_sha),
            head_sha: Some(&diff.head_sha),
            old_path: old_path.as_deref(),
            new_path: new_path.as_deref(),
            old_line: np.old_line,
            new_line: np.new_line,
            start_old_line: np.start_old_line,
            start_new_line: np.start_new_line,
        };
    }
    if internal && !members {
        return Err(ApiError::forbidden("internal comments need at least the Reporter role"));
    }
    if internal {
        past_role(state, principal, p.id, "Internal", forgust_db::access::REPORTER).await;
    }
    let id = mrdb::add_note(&state.db, mr.id, Some(user.id), parent_id, body, false, internal, pos).await?;
    mrdb::touch(&state.db, mr.id).await?;
    super::people::reviewed(state, mr, user.id, super::people::ReviewAction::Commented).await;
    let note = mrdb::note(&state.db, mr.id, id).await?.ok_or(ApiError::NotFound)?;
    state.events.publish(Event::MergeRequest { project_id: p.id, iid: mr.iid });
    note_webhook(state, p, mr, &note, &user.username).await;
    let mentioned = super::refs::on_write(state, p, &user, mr_target(mr), body, None, internal).await;
    done(state, user.id, p, mr).await;
    super::notify::merge_request_note(state, p, mr, &user, &note, &mentioned).await;
    // `/label ~bug`, `/merge`: the bot's to carry out
    super::bot::on_note(state, principal, p, super::bot::Target::MergeRequest(mr), Some(note.id), body, note.internal).await;
    Ok(note)
}

/// The `note` webhook of a merge request's comment (an internal one only to
/// the hooks that asked for confidential notes).
pub(crate) async fn note_webhook(state: &AppState, p: &Project, mr: &MergeRequest, note: &Note, author: &str) {
    super::webhooks::emit_members_only(
        state,
        p,
        "note",
        note.internal,
        json!({ "object_kind": "note", "project": project_json(state, p), "merge_request": { "iid": mr.iid, "title": mr.title },
                "note": { "id": note.id, "body": note.body, "author": author, "new_path": note.new_path, "new_line": note.new_line,
                          "internal": note.internal, "noteable_type": "MergeRequest" } }),
    )
    .await;
}

/// A note's position on another version of the MR.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MappedPosition {
    pub version: i32,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub old_line: Option<i32>,
    pub new_line: Option<i32>,
}

/// Where a positioned note lands on `to` (None = outdated). New-side lines move
/// through diff(note head → version head); old-side lines through diff(note base →
/// version base). The result is cached by (note, version head).
pub async fn map_position(state: &AppState, project_id: i64, note: &Note, to: &MrDiff) -> ApiResult<Option<MappedPosition>> {
    let (Some(head), Some(base)) = (&note.head_sha, &note.base_sha) else { return Ok(None) };
    let key = crate::state::ResponseCache::key(project_id, "notepos", &[&note.id.to_string(), &to.head_sha, &to.base_sha]);
    if let Some(b) = state.cache.get(&key).await {
        return Ok(serde_json::from_slice(&b).unwrap_or(None));
    }
    let (from_sha, to_sha, path, line, new_side) = match (note.new_line, note.old_line) {
        (Some(l), _) => (head.as_str(), to.head_sha.as_str(), note.new_path.as_deref(), l, true),
        (None, Some(l)) => (base.as_str(), to.base_sha.as_str(), note.old_path.as_deref(), l, false),
        _ => return Ok(None),
    };
    // an import, or a comment from before they were checked, may have one that is no line's
    let (Some(path), Ok(line @ 1..)) = (path, u32::try_from(line)) else { return Ok(None) };
    let mapped = if from_sha == to_sha {
        Some((path.to_string(), line))
    } else {
        let d = state
            .storage
            .diff(
                project_id,
                Some(from_sha),
                to_sha,
                DiffOptions { offset: 0, limit: 10, max_lines_per_file: usize::MAX, paths: Some(vec![path.to_string()]) },
            )
            .await?;
        match d.files.iter().find(|f| f.old_path == path) {
            None => Some((path.to_string(), line)),
            Some(f) => map_old_line_to_new(f, line).map(|l| (f.new_path.clone(), l)),
        }
    };
    let result = mapped.and_then(|(path, line)| {
        let line = i32::try_from(line).ok()?;
        Some(MappedPosition {
            version: to.version,
            old_path: if new_side { note.old_path.clone() } else { Some(path.clone()) },
            new_path: if new_side { Some(path) } else { note.new_path.clone() },
            old_line: if new_side { None } else { Some(line) },
            new_line: if new_side { Some(line) } else { None },
        })
    });
    state.cache.put(key, serde_json::to_vec(&result).unwrap_or_default().into()).await;
    Ok(result)
}

pub async fn resolve_thread(
    state: &AppState,
    principal: &Principal,
    p: &Project,
    mr: &MergeRequest,
    note_id: i64,
    resolved: bool,
) -> ApiResult<()> {
    crate::auth::authz::writable(p)?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    let note = visible_note(state, principal, p, mr, note_id).await?;
    if note.parent_id.is_some() || note.system {
        return Err(ApiError::bad("resolve the first comment of a thread"));
    }
    if mr.author_id != Some(user.id) && note.author_id != Some(user.id) {
        require_project(state, principal, ProjectAction::Push, p).await?;
    }
    mrdb::set_resolved(&state.db, note.id, resolved.then_some(user.id)).await?;
    state.events.publish(Event::MergeRequest { project_id: p.id, iid: mr.iid });
    super::auto_merge::poke(state, p.id, mr.iid).await;
    Ok(())
}

/// Authors edit their own notes; Maintainers can delete any.
pub async fn edit_note(
    state: &AppState,
    principal: &Principal,
    p: &Project,
    mr: &MergeRequest,
    note_id: i64,
    body: Option<&str>,
) -> ApiResult<()> {
    let note = visible_note(state, principal, p, mr, note_id).await?;
    super::check_note_change(state, principal, p, note.author_id, note.system, body).await?;
    match body {
        Some(b) => {
            mrdb::edit_note(&state.db, note.id, b).await?;
            if let Some(user) = principal.direct_user() {
                super::refs::on_write(state, p, user, mr_target(mr), b, Some(&note.body), note.internal).await;
            }
        }
        None => mrdb::delete_note(&state.db, note.id).await?,
    }
    state.events.publish(Event::MergeRequest { project_id: p.id, iid: mr.iid });
    Ok(())
}

/// A note of the merge request, if `principal` may see it (an internal one:
/// Reporters and up), or 404.
pub async fn visible_note(state: &AppState, principal: &Principal, p: &Project, mr: &MergeRequest, note_id: i64) -> ApiResult<Note> {
    let note = mrdb::note(&state.db, mr.id, note_id).await?.ok_or(ApiError::NotFound)?;
    if note.internal && !can_project(state, principal, ProjectAction::ReadInternal, p).await? {
        return Err(ApiError::NotFound);
    }
    Ok(note)
}

// ------------------------------------------------------------------ side effects

pub(crate) fn mr_target(m: &MergeRequest) -> super::refs::Target<'_> {
    super::refs::Target::MergeRequest { id: m.id, iid: m.iid, title: &m.title }
}

/// Someone acted on the MR: their to-dos about it are done.
async fn done(state: &AppState, user_id: i64, p: &Project, m: &MergeRequest) {
    match forgust_db::todos::done_for_target(&state.db, user_id, p.id, "merge_request", m.iid).await {
        Ok(d) => crate::api::user::bell_follows(state, user_id, d),
        Err(e) => tracing::warn!(error = %e, "to-dos not marked done"),
    }
}

pub fn project_json(state: &AppState, p: &Project) -> serde_json::Value {
    json!({ "id": p.id, "name": p.name, "path_with_namespace": p.full_path, "web_url": state.cfg.web_url(&p.full_path) })
}

pub fn merge_request_payload(
    state: &AppState,
    p: &Project,
    mr: &MergeRequest,
    action: &str,
    user: Option<&User>,
    diff: Option<&MrDiff>,
) -> serde_json::Value {
    json!({
        "object_kind": "merge_request",
        "event_type": "merge_request",
        "user": user.map(|u| json!({ "id": u.id, "username": u.username, "name": u.name })),
        "project": project_json(state, p),
        "object_attributes": {
            "iid": mr.iid, "title": mr.title, "description": mr.description, "state": mr.state, "action": action,
            "source_branch": mr.source_branch, "target_branch": mr.target_branch, "draft": mr.draft,
            "merge_commit_sha": mr.merge_commit_sha, "last_commit": diff.map(|d| d.head_sha.clone()),
            "url": state.cfg.mr_url(&p.full_path, mr.iid),
        }
    })
}

/// Live update, webhook and email after a state change.
async fn after_change(state: &AppState, p: &Project, mr: &MergeRequest, action: &str, user: Option<&User>) {
    state.events.publish(Event::MergeRequest { project_id: p.id, iid: mr.iid });
    let latest = mrdb::latest_diff(&state.db, mr.id).await.ok().flatten();
    super::webhooks::emit(state, p, "merge_request", merge_request_payload(state, p, mr, action, user, latest.as_ref())).await;
    if action != "open" {
        super::notify::merge_request_state(state, p, mr, action, user).await;
    }
}
