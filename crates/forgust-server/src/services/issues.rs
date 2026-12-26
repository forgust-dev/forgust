//! Issues (M5): minimal by design (title, body, state, labels, comments), so the
//! importer has somewhere to put the issues it moves.
//!
//! Anyone who can see a project can open issues and comment; the author or a
//! Developer+ can edit, close and relabel; Maintainers can delete any comment.
//!
//! A confidential issue is seen by the project's Reporters and up, its author
//! and its assignees (the SQL function `issue_visible` decides it for every
//! list, count and reference); an internal comment by Reporters and up.

use forgust_db::issues::{self as idb, Issue, Label, NewIssue, NewIssueNote};
use forgust_db::merge_requests::next_iid;
use forgust_db::projects::Project;

use crate::auth::Principal;
use crate::auth::authz::{ProjectAction, can_project, past_role, require_project};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

fn check_title(t: &str) -> ApiResult<&str> {
    let t = t.trim();
    if t.is_empty() || t.len() > 255 {
        return Err(ApiError::bad("a title of 1-255 characters is required"));
    }
    Ok(t)
}

/// Label ids for names; every name must exist in the project.
pub async fn resolve_labels(state: &AppState, project_id: i64, names: &[String]) -> ApiResult<Vec<Label>> {
    let mut names: Vec<String> = names.iter().map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect();
    names.sort();
    names.dedup();
    let found = idb::labels_by_name(&state.db, project_id, &names).await?;
    if let Some(missing) = names.iter().find(|n| !found.iter().any(|l| &l.name == *n)) {
        return Err(ApiError::bad(format!("no label `{missing}` in this project")));
    }
    Ok(found)
}

/// Colors given to labels created on the fly, in turn.
const PALETTE: [&str; 10] = ["#6366f1", "#0ea5e9", "#14b8a6", "#22c55e", "#eab308", "#f97316", "#ef4444", "#ec4899", "#a855f7", "#64748b"];

/// A label's name (trimmed): 1-255 characters, no comma (lists are comma-separated).
pub fn valid_label_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && !name.contains(',')
}

/// Create the labels of `names` the project lacks (GitLab does this when an
/// issue or MR names a new label). Setting labels is for Developers.
pub async fn ensure_labels(state: &AppState, principal: &Principal, p: &Project, names: &[String]) -> ApiResult<()> {
    if names.is_empty() {
        return Ok(());
    }
    require_project(state, principal, ProjectAction::Push, p).await.map_err(|_| ApiError::forbidden("only Developers can set labels"))?;
    let project_id = p.id;
    let existing = idb::label_names(&state.db, project_id).await?;
    let mut n = existing.len();
    for name in names.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if !valid_label_name(name) || existing.iter().any(|l| l == name) {
            continue;
        }
        idb::upsert_label(&state.db, project_id, name, PALETTE[n % PALETTE.len()], "").await?;
        n += 1;
    }
    Ok(())
}

pub struct CreateIssue<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub labels: &'a [String],
    pub confidential: bool,
}

/// Whether `principal` may see the issue (its project already seen): a
/// confidential one is for Reporters and up, its author and its assignees.
pub async fn may_see(state: &AppState, principal: &Principal, issue: &Issue) -> ApiResult<bool> {
    Ok(!issue.confidential || idb::visible(&state.db, issue.id, principal.search_viewer()).await?)
}

/// [`may_see`], or 404: a confidential issue is not known to the others.
pub async fn require_see(state: &AppState, principal: &Principal, issue: &Issue) -> ApiResult<()> {
    if may_see(state, principal, issue).await? { Ok(()) } else { Err(ApiError::NotFound) }
}

/// The author, an assignee, or a Reporter+ (`members`: [`ProjectAction::ReadInternal`])
/// may make an issue confidential or not.
pub async fn may_set_confidential(state: &AppState, principal: &Principal, issue: &Issue, members: bool) -> ApiResult<bool> {
    let Some(user) = principal.direct_user() else { return Ok(false) };
    if members || issue.author_id == Some(user.id) {
        return Ok(true);
    }
    let assignees = forgust_db::people::issue_assignees(&state.db, &[issue.id]).await?;
    Ok(assignees.iter().any(|(_, u)| u.id == user.id))
}

pub async fn create(state: &AppState, principal: &Principal, p: &Project, req: CreateIssue<'_>) -> ApiResult<Issue> {
    require_project(state, principal, ProjectAction::Read, p).await?;
    crate::auth::authz::writable(p)?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    let title = check_title(req.title)?;
    // labels are a triage tool: only Developer+ may set them
    let labels = if req.labels.is_empty() {
        Vec::new()
    } else {
        require_project(state, principal, ProjectAction::Push, p).await?;
        resolve_labels(state, p.id, req.labels).await?
    };
    let mut tx = state.db.begin().await?;
    let iid = next_iid(&mut *tx, p.id, "issues").await?;
    let id = idb::insert(
        &mut *tx,
        NewIssue {
            project_id: p.id,
            iid,
            title,
            description: req.description,
            author_id: Some(user.id),
            imported_author: None,
            state: "opened",
            created_at: None,
            updated_at: None,
            closed_at: None,
            milestone_id: None,
            due_date: None,
            confidential: req.confidential,
        },
    )
    .await?;
    idb::set_issue_labels(&mut tx, id, &labels.iter().map(|l| l.id).collect::<Vec<_>>()).await?;
    tx.commit().await?;
    let issue = idb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    super::refs::on_write(state, p, user, issue_target(&issue), &issue.description, None, false).await;
    super::notify::new_issue(state, p, &issue, user).await;
    hook(state, p, &issue, user, "open").await;
    Ok(issue)
}

pub(crate) fn issue_target(i: &Issue) -> super::refs::Target<'_> {
    super::refs::Target::Issue { id: i.id, iid: i.iid, title: &i.title, confidential: i.confidential }
}

/// The `issue` webhook (`confidential_issue` for a confidential one). `action`:
/// open, close, reopen or update.
pub(crate) async fn hook(state: &AppState, p: &Project, i: &Issue, user: &forgust_db::users::User, action: &str) {
    let payload = serde_json::json!({
        "object_kind": "issue",
        "user": { "id": user.id, "username": user.username, "name": user.name },
        "project": super::mr::project_json(state, p),
        "object_attributes": {
            "id": i.id, "iid": i.iid, "title": i.title, "description": i.description, "state": i.state,
            "confidential": i.confidential, "action": action, "url": state.cfg.issue_url(&p.full_path, i.iid),
            "created_at": i.created_at, "updated_at": i.updated_at,
        },
    });
    super::webhooks::emit_members_only(state, p, "issue", i.confidential, payload).await;
}

async fn done(state: &AppState, user_id: i64, p: &Project, i: &Issue) {
    match forgust_db::todos::done_for_target(&state.db, user_id, p.id, "issue", i.iid).await {
        Ok(d) => crate::api::user::bell_follows(state, user_id, d),
        Err(e) => tracing::warn!(error = %e, "to-dos not marked done"),
    }
}

/// The author or a Developer+ may edit, close and reopen.
pub async fn may_edit(state: &AppState, principal: &Principal, p: &Project, issue: &Issue) -> ApiResult<()> {
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    if issue.author_id == Some(user.id) {
        require_project(state, principal, ProjectAction::Read, p).await?;
        return crate::auth::authz::writable(p);
    }
    require_project(state, principal, ProjectAction::Push, p).await
}

#[derive(Default)]
pub struct UpdateIssue<'a> {
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    /// Some(true) reopens, Some(false) closes.
    pub open: Option<bool>,
    /// Replace the labels (names).
    pub labels: Option<&'a [String]>,
    pub confidential: Option<bool>,
}

pub async fn update(state: &AppState, principal: &Principal, p: &Project, issue: &Issue, req: UpdateIssue<'_>) -> ApiResult<Issue> {
    // the confidential switch is the author's, an assignee's or a Reporter's;
    // the rest the author's or a Developer's
    let confidential = req.confidential.filter(|c| *c != issue.confidential);
    let edits = req.title.is_some() || req.description.is_some() || req.open.is_some() || req.labels.is_some();
    if confidential.is_none() || edits {
        may_edit(state, principal, p, issue).await?;
    }
    if confidential.is_some() {
        require_project(state, principal, ProjectAction::Read, p).await?;
        crate::auth::authz::writable(p)?;
        let members = can_project(state, principal, ProjectAction::ReadInternal, p).await?;
        if !may_set_confidential(state, principal, issue, members).await? {
            return Err(ApiError::forbidden("only the author, an assignee or a Reporter can change whether an issue is confidential"));
        }
        // edited too: `may_edit` said it
        if !edits && !may_set_confidential(state, principal, issue, false).await? {
            past_role(state, principal, p.id, "Internal", forgust_db::access::REPORTER).await;
        }
    }
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    let new_labels = match req.labels {
        Some(names) => {
            require_project(state, principal, ProjectAction::Push, p).await?;
            Some(resolve_labels(state, p.id, names).await?)
        }
        None => None,
    };
    let mut tx = state.db.begin().await?;
    if req.title.is_some() || req.description.is_some() {
        let title = check_title(req.title.unwrap_or(&issue.title))?;
        idb::update_details(&mut *tx, issue.id, title, req.description.unwrap_or(&issue.description)).await?;
    }
    let system = |body: &str| SystemNote { issue_id: issue.id, author_id: Some(user.id), body: body.to_string() };
    if let Some(open) = req.open
        && open != (issue.state == "opened")
    {
        idb::set_state(&mut *tx, issue.id, open, Some(user.id)).await?;
        let n = system(if open { "reopened" } else { "closed" });
        idb::add_note(&mut *tx, n.as_new()).await?;
    }
    if let Some(c) = confidential {
        idb::set_confidential(&mut *tx, issue.id, c).await?;
        let n = system(if c { "made the issue confidential" } else { "made the issue visible to everyone" });
        idb::add_note(&mut *tx, n.as_new()).await?;
    }
    if let Some(labels) = new_labels {
        let before: Vec<Label> = idb::labels_of_issues(&mut *tx, &[issue.id]).await?.into_iter().map(|(_, l)| l).collect();
        let added: Vec<&str> = labels.iter().filter(|l| !before.iter().any(|b| b.id == l.id)).map(|l| l.name.as_str()).collect();
        let removed: Vec<&str> = before.iter().filter(|b| !labels.iter().any(|l| l.id == b.id)).map(|l| l.name.as_str()).collect();
        idb::set_issue_labels(&mut tx, issue.id, &labels.iter().map(|l| l.id).collect::<Vec<_>>()).await?;
        if let Some(text) = label_change(&added, &removed) {
            idb::add_note(&mut *tx, system(&text).as_new()).await?;
        }
        idb::touch(&mut *tx, issue.id).await?;
    }
    tx.commit().await?;
    let now = idb::find(&state.db, p.id, issue.iid).await?.ok_or(ApiError::NotFound)?;
    if now.description != issue.description {
        super::refs::on_write(state, p, user, issue_target(&now), &now.description, Some(&issue.description), false).await;
        // a ticked box in the Dependency Dashboard
        super::renovate::on_description_edit(state, p.id, issue.author_id, user, &issue.description, &now.description).await;
    }
    if req.open.is_some() {
        done(state, user.id, p, issue).await;
    }
    if now.state != issue.state {
        super::notify::issue_state(state, p, &now, now.state == "opened", user).await;
    }
    if now.updated_at != issue.updated_at {
        let action = match (now.state != issue.state, now.state.as_str()) {
            (true, "opened") => "reopen",
            (true, _) => "close",
            _ => "update",
        };
        hook(state, p, &now, user, action).await;
    }
    Ok(now)
}

/// "added ~bug ~ui and removed ~triage", or None when nothing changed.
pub fn label_change(added: &[&str], removed: &[&str]) -> Option<String> {
    let list = |v: &[&str]| v.iter().map(|n| format!("~\"{n}\"")).collect::<Vec<_>>().join(" ");
    match (added.is_empty(), removed.is_empty()) {
        (true, true) => None,
        (false, true) => Some(format!("added {}", list(added))),
        (true, false) => Some(format!("removed {}", list(removed))),
        (false, false) => Some(format!("added {} and removed {}", list(added), list(removed))),
    }
}

/// A comment, or a reply under the first comment of a thread (`parent_id`); an
/// `internal` one (Reporters and up write and read those).
pub async fn add_note(
    state: &AppState,
    principal: &Principal,
    p: &Project,
    issue: &Issue,
    body: &str,
    parent_id: Option<i64>,
    internal: bool,
) -> ApiResult<i64> {
    require_project(state, principal, ProjectAction::Read, p).await?;
    crate::auth::authz::writable(p)?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    if body.trim().is_empty() {
        return Err(ApiError::bad("the comment is empty"));
    }
    let members = can_project(state, principal, ProjectAction::ReadInternal, p).await?;
    let mut internal = internal;
    if let Some(pid) = parent_id {
        // one the viewer may not read is not there
        let parent = idb::note(&state.db, issue.id, pid).await?.filter(|n| members || !n.internal).ok_or(ApiError::NotFound)?;
        if parent.parent_id.is_some() || parent.system {
            return Err(ApiError::bad("replies go to the first comment of a thread"));
        }
        // a reply is as internal as its thread: an internal one in a public
        // thread would read as public to everyone around it
        if internal && !parent.internal {
            return Err(ApiError::bad("a reply in a public thread cannot be internal: start an internal thread"));
        }
        internal = parent.internal;
    }
    if internal && !members {
        return Err(ApiError::forbidden("internal comments need at least the Reporter role"));
    }
    if internal {
        past_role(state, principal, p.id, "Internal", forgust_db::access::REPORTER).await;
    }
    let mut tx = state.db.begin().await?;
    let id = idb::add_note(
        &mut *tx,
        NewIssueNote {
            issue_id: issue.id,
            author_id: Some(user.id),
            imported_author: None,
            body,
            system: false,
            created_at: None,
            internal,
            parent_id,
        },
    )
    .await?;
    idb::touch(&mut *tx, issue.id).await?;
    tx.commit().await?;
    let mentioned = super::refs::on_write(state, p, user, issue_target(issue), body, None, internal).await;
    super::notify::issue_note(state, p, issue, user, body, internal, &mentioned).await;
    done(state, user.id, p, issue).await;
    let payload = serde_json::json!({
        "object_kind": "note", "project": super::mr::project_json(state, p),
        "issue": { "iid": issue.iid, "title": issue.title, "confidential": issue.confidential },
        "note": { "id": id, "body": body, "author": user.username, "internal": internal, "noteable_type": "Issue" },
    });
    super::webhooks::emit_members_only(state, p, "note", internal || issue.confidential, payload).await;
    // `/label ~bug`, `/close`: the bot's to carry out
    super::bot::on_note(state, principal, p, super::bot::Target::Issue(issue), None, body, internal).await;
    Ok(id)
}

/// A comment of the issue, if `principal` may see it (an internal one:
/// Reporters and up), or 404.
pub async fn visible_note(state: &AppState, principal: &Principal, p: &Project, issue: &Issue, note_id: i64) -> ApiResult<idb::IssueNote> {
    let note = idb::note(&state.db, issue.id, note_id).await?.ok_or(ApiError::NotFound)?;
    if note.internal && !can_project(state, principal, ProjectAction::ReadInternal, p).await? {
        return Err(ApiError::NotFound);
    }
    Ok(note)
}

/// Authors edit their own comments; Maintainers can delete any.
pub async fn edit_note(
    state: &AppState,
    principal: &Principal,
    p: &Project,
    issue: &Issue,
    note_id: i64,
    body: Option<&str>,
) -> ApiResult<()> {
    let note = visible_note(state, principal, p, issue, note_id).await?;
    super::check_note_change(state, principal, p, note.author_id, note.system, body).await?;
    match body {
        Some(b) => {
            idb::edit_note(&state.db, note.id, b).await?;
            if let Some(user) = principal.direct_user() {
                super::refs::on_write(state, p, user, issue_target(issue), b, Some(&note.body), note.internal).await;
            }
        }
        None => idb::delete_note(&state.db, note.id).await?,
    }
    Ok(())
}

/// A system note ("closed", "added ~bug") with an owned body.
struct SystemNote {
    issue_id: i64,
    author_id: Option<i64>,
    body: String,
}

impl SystemNote {
    fn as_new(&self) -> NewIssueNote<'_> {
        NewIssueNote {
            issue_id: self.issue_id,
            author_id: self.author_id,
            imported_author: None,
            body: &self.body,
            system: true,
            created_at: None,
            internal: false,
            parent_id: None,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn label_change_text() {
        assert_eq!(super::label_change(&[], &[]), None);
        assert_eq!(super::label_change(&["bug"], &[]).as_deref(), Some("added ~\"bug\""));
        assert_eq!(super::label_change(&["a", "b"], &["c"]).as_deref(), Some("added ~\"a\" ~\"b\" and removed ~\"c\""));
    }
}
