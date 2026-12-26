//! Backports (ADR-0026): `/backport release/1.2` in a comment, or the label
//! `backport/release/1.2`, carries a merge request over to another branch once
//! it is merged: its commits (the squash commit when it was squashed) are
//! replayed on a new branch, and a merge request is opened from it.
//!
//! It is done in the name of whoever asked, who must be allowed to merge into
//! the branch: when they ask, and again when it is done. A label that the bot
//! puts on by its own rules asks for nothing.
//!
//! On conflict nothing is pushed: a comment names the files, and gives the
//! commands to do it by hand.

use forgust_db::bot::WaitingBackport;
use forgust_db::merge_requests::{self as mrdb, MergeRequest};
use forgust_db::projects::Project;
use forgust_db::users::User;
use forgust_storage::{StorageError, ZERO_OID};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use super::parse::Kind;
use super::{Outcome, code, refused, said};
use crate::auth::Principal;
use crate::error::{ApiError, ApiResult};
use crate::jobs::{JobRequest, PostReceive, RefUpdate};
use crate::services::mr;
use crate::state::AppState;

/// `backport/release/1.2`: the label that asks for a backport to `release/1.2`.
pub const LABEL: &str = "backport/";
/// At most this many branches in one command.
pub const MAX_BRANCHES: usize = 10;
/// The longest title [`mr::create`] takes, in bytes.
const MAX_TITLE: usize = 255;
/// At most this many files named in a comment.
const MAX_FILES: usize = 20;
/// Goes on with a cherry-pick once its conflicts are resolved.
const PICK_ON: &str = "git cherry-pick --continue";

/// The branches these labels ask for a backport to.
pub(super) fn asked_by(labels: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<String> {
    labels.into_iter().filter_map(|n| n.as_ref().strip_prefix(LABEL).map(str::to_string)).collect()
}

/// The branch a backport is made on: one of its own for each target.
fn source_branch(iid: i64, target: &str) -> String {
    format!("backport/{iid}/{target}")
}

/// Whether `name` is a branch, to the letter: git also reads `release/1.2-1-gabc1234` as a
/// commit, a name the rules of protected branches would not know.
async fn is_branch(state: &AppState, p: &Project, name: &str) -> ApiResult<bool> {
    if mr::branch_head(state, p.id, name).await?.is_none() {
        return Ok(false);
    }
    let full = format!("refs/heads/{name}");
    Ok(state.storage.ref_targets(p.id, &[&full]).await?.iter().any(|(n, _)| *n == full))
}

// -------------------------------------------------------------------- asking

/// Ask for the backport of `m` to `branch`: now if it is merged, else once it is.
async fn request(
    state: &AppState,
    principal: &Principal,
    user: &User,
    p: &Project,
    m: &MergeRequest,
    branch: &str,
    by_label: bool,
) -> Outcome {
    if m.state == "closed" {
        return refused("the merge request is closed");
    }
    if branch == m.target_branch {
        return refused(format!("{} is the branch it merges into", code(branch)));
    }
    // before whether the branch exists, which is not for everyone
    if !mr::branch_rights(state, principal, p, branch, false).await? {
        return refused(format!("you are not allowed to merge into {}", code(branch)));
    }
    if !is_branch(state, p, branch).await? {
        return refused(format!("there is no branch {}", code(branch)));
    }
    if let Some((iid, was, source)) = forgust_db::bot::backport_opened(&state.db, m.id, branch).await? {
        // closed and its branch deleted: given up, it may be asked for again
        if was != "closed" {
            return refused(format!("!{iid} is its backport to {}", code(branch)));
        }
        if mr::branch_head(state, p.id, &source).await?.is_some() {
            return refused(format!("!{iid} is its backport to {}: reopen it, or delete its branch first", code(branch)));
        }
    }
    let mut conn = state.db.acquire().await?;
    let asked = forgust_db::bot::ask_backport(&mut *conn, m.id, branch, (user.id, principal.is_admin()), by_label).await?;
    // read after it is written: merged meanwhile, the merge may not have seen it
    let merged = mrdb::find(&mut *conn, p.id, m.iid).await?.is_some_and(|m| m.state == "merged");
    if merged {
        state.jobs.enqueue(&mut conn, Backport { project_id: p.id, iid: m.iid }.request()).await?;
    }
    drop(conn);
    if asked {
        audit(state, p, "backport_requested", json!({ "merge_request": m.iid, "branch": branch, "by": user.id, "label": by_label })).await;
        if !merged {
            mr::activity(state, m, Some(user.id), &format!("asked for a backport to {} once this is merged", code(branch))).await;
        }
    }
    Ok(Ok(()))
}

/// Ask for each of these backports on its own, one refused leaving the others: the branches
/// refused, and why.
pub(super) async fn request_all(
    state: &AppState,
    principal: &Principal,
    user: &User,
    p: &Project,
    m: &MergeRequest,
    branches: &[String],
    by_label: bool,
) -> ApiResult<Vec<(String, String)>> {
    let mut out = Vec::new();
    for branch in branches {
        let why = match request(state, principal, user, p, m, branch, by_label).await {
            Ok(Ok(())) => continue,
            Ok(Err(why)) => why,
            Err(e) => said(e)?,
        };
        out.push((branch.clone(), why));
    }
    Ok(out)
}

/// The labels of a merge request changed: those of [`LABEL`] put on by a person ask for a
/// backport, those taken off cancel it. What is refused, the bot says in a comment.
pub(crate) async fn on_labels(state: &AppState, principal: &Principal, p: &Project, m: &MergeRequest, added: &[&str], removed: &[&str]) {
    let (added, removed) = (asked_by(added), asked_by(removed));
    if added.is_empty() && removed.is_empty() {
        return;
    }
    let done: ApiResult<()> = async {
        if !super::is_on(state, p.id).await? {
            return Ok(());
        }
        let Some(user) = principal.direct_user() else { return Ok(()) };
        if !removed.is_empty() {
            cancel(state, m, user.id, &removed).await?;
        }
        // the bot's own labels, by its rules; a `/label` is asked by its writer ([`super::Ctx`])
        if user.is_builtin_bot() {
            return Ok(());
        }
        let refused = labeled(state, principal, user, p, m, &added).await?;
        if !refused.is_empty() {
            let list = refused.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n");
            comment(state, p, m, &format!("@{} I could not do everything the labels ask:\n\n{list}", user.username)).await;
        }
        Ok(())
    }
    .await;
    // the labels are saved whatever happens here
    if let Err(e) = done {
        tracing::warn!(project_id = p.id, iid = m.iid, error = ?e, "bot: backport labels not read");
    }
}

/// The labels that asked for these went: what still waits for them is canceled, by `by`.
async fn cancel(state: &AppState, m: &MergeRequest, by: i64, branches: &[String]) -> ApiResult<()> {
    for branch in forgust_db::bot::cancel_label_backports(&state.db, m.id, branches).await? {
        mr::activity(state, m, Some(by), &format!("canceled the backport to {}", code(&branch))).await;
    }
    Ok(())
}

/// Ask for a backport to each of these branches, by label: what was refused, and why.
pub(super) async fn labeled(
    state: &AppState,
    principal: &Principal,
    user: &User,
    p: &Project,
    m: &MergeRequest,
    branches: &[String],
) -> ApiResult<Vec<String>> {
    if branches.is_empty() {
        return Ok(Vec::new());
    }
    match super::rules(state, p, Some(&m.target_branch)).await? {
        Ok(rules) if rules.command(Kind::Backport).enabled => {}
        // turned off: a label like any other
        Ok(_) => return Ok(Vec::new()),
        Err(e) => return Ok(vec![format!("{} cannot be used ({e})", code(super::config::PATH))]),
    }
    let refused = request_all(state, principal, user, p, m, branches, true).await?;
    Ok(refused.into_iter().map(|(branch, why)| format!("{}: {why}", code(&format!("~{LABEL}{branch}")))).collect())
}

// --------------------------------------------------------------------- doing

/// The backports of one merge request, once merged.
#[derive(Debug, Serialize, Deserialize)]
pub struct Backport {
    pub project_id: i64,
    pub iid: i64,
}

impl Backport {
    pub fn request(self) -> JobRequest {
        JobRequest {
            task: <Self as graphile_worker::TaskHandler>::IDENTIFIER,
            // one at a time in a project: two of the same merge request would race for the branch
            queue: Some(format!("backport:{}", self.project_id)),
            job_key: Some(format!("backport:{}:{}", self.project_id, self.iid)),
            payload: serde_json::to_value(&self).unwrap_or_default(),
            max_attempts: Some(5),
        }
    }
}

impl graphile_worker::TaskHandler for Backport {
    const IDENTIFIER: &'static str = "bot_backport";

    async fn run(self, ctx: graphile_worker::WorkerContext) -> impl graphile_worker::IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        let last = ctx.job().attempts() >= ctx.job().max_attempts();
        run(state, self.project_id, self.iid, last).await.map_err(|e| format!("{e:?}"))
    }
}

/// Do what waits. One the server could not do is tried again, until the `last` time.
async fn run(state: &AppState, project_id: i64, iid: i64, last: bool) -> ApiResult<()> {
    let Some(m) = mrdb::find(&state.db, project_id, iid).await?.filter(|m| m.state == "merged") else { return Ok(()) };
    let waiting = forgust_db::bot::waiting_backports(&state.db, m.id).await?;
    if waiting.is_empty() || !super::is_on(state, project_id).await? {
        return Ok(());
    }
    let Some(p) = forgust_db::projects::find(&state.db, project_id).await? else { return Ok(()) };
    let waiting = still_labeled(state, &m, waiting).await?;
    // the same for every branch, read by the first that needs it
    let brought = OnceCell::new();
    let mut again = None;
    for w in waiting {
        let user = match w.user_id {
            Some(id) => forgust_db::users::find(&state.db, id).await?.filter(User::is_active),
            None => None,
        };
        let who = user.as_ref().map(|u| format!("@{} ", u.username)).unwrap_or_default();
        let failed = match one(state, &p, &m, &w, user, &brought).await {
            Ok(Ok(opened)) => {
                forgust_db::bot::backport_done(&state.db, w.id, opened.id).await?;
                let details = json!({ "merge_request": iid, "branch": w.branch, "by": w.user_id, "backport": opened.iid });
                audit(state, &p, "backport_opened", details).await;
                let bot = super::account(state).await?.id;
                mr::activity(state, &m, Some(bot), &format!("opened !{}, the backport to {}", opened.iid, code(&w.branch))).await;
                continue;
            }
            Ok(Err(f)) => f,
            Err(e) => match said(e) {
                Ok(why) => Failed::because(why),
                Err(_) if last => Failed::because("something went wrong on the server"),
                Err(e) => {
                    again = Some(e);
                    continue;
                }
            },
        };
        // canceled meanwhile, or taken over by somebody whose own run follows: not theirs to hear
        if !forgust_db::bot::backport_failed(&state.db, &w).await? {
            continue;
        }
        let details = json!({ "merge_request": iid, "branch": w.branch, "by": w.user_id, "reason": failed.why, "files": failed.files() });
        audit(state, &p, "backport_failed", details).await;
        comment(state, &p, &m, &format!("{who}I could not backport this to {}: {}", code(&w.branch), failed.text())).await;
    }
    again.map_or(Ok(()), Err)
}

/// Without those whose label is gone: the project's label deleted or renamed, which changes no
/// merge request by itself.
async fn still_labeled(state: &AppState, m: &MergeRequest, waiting: Vec<WaitingBackport>) -> ApiResult<Vec<WaitingBackport>> {
    if !waiting.iter().any(|w| w.by_label) {
        return Ok(waiting);
    }
    let labels = forgust_db::issues::labels_of_mrs(&state.db, &[m.id]).await?;
    let labeled = asked_by(labels.iter().map(|(_, l)| &l.name));
    let (kept, gone): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|w| !w.by_label || labeled.contains(&w.branch));
    if !gone.is_empty() {
        let bot = super::account(state).await?.id;
        let gone: Vec<String> = gone.into_iter().map(|w| w.branch).collect();
        cancel(state, m, bot, &gone).await?;
    }
    Ok(kept)
}

/// Said to nobody: `backport_failed` finds it is no longer that asker's.
const NOT_THEIRS: &str = "it was canceled or asked for by somebody else meanwhile";

/// Why a backport was not made.
#[derive(Debug)]
struct Failed {
    why: String,
    /// The files in conflict, and how to do it by hand.
    conflict: Option<(Vec<String>, String)>,
}

impl Failed {
    fn because(why: impl Into<String>) -> Self {
        Failed { why: why.into(), conflict: None }
    }

    fn files(&self) -> &[String] {
        self.conflict.as_ref().map_or(&[], |(files, _)| files)
    }

    fn text(&self) -> String {
        let mut out = self.why.clone();
        if let Some((files, steps)) = &self.conflict {
            out.push_str(" in:\n");
            for f in files.iter().take(MAX_FILES) {
                out.push_str(&format!("\n- {}", code(f)));
            }
            if files.len() > MAX_FILES {
                out.push_str(&format!("\n- and {} more", files.len() - MAX_FILES));
            }
            out.push_str(&format!("\n\nNothing was pushed. To do it by hand:\n\n{steps}"));
        }
        out
    }
}

/// What a merge request brought to its target: `base..head`.
#[derive(Debug)]
struct Landed {
    base: String,
    head: String,
    /// No merge among its commits: they are replayed one by one, else as one.
    linear: bool,
    /// The command that picks the same, and the one that goes on once its conflicts are resolved.
    pick: (String, &'static str),
}

/// None: the repository lacks it (imported without its commits).
async fn landed(state: &AppState, p: &Project, m: &MergeRequest) -> ApiResult<Option<Landed>> {
    let Some(sha) = m.merge_commit_sha.clone() else { return Ok(None) };
    let Some(commit) = state.storage.commits_named(p.id, std::slice::from_ref(&sha)).await?.pop() else { return Ok(None) };
    let (base, head, pick) = match (mrdb::merged_onto(&state.db, m.id).await?, &commit.parents[..]) {
        // a merge commit: its own commits
        (Some(onto), [first, second]) if *first == onto => {
            let pick = Some((format!("git cherry-pick -x -m 1 {sha}"), PICK_ON));
            match state.storage.merge_base(p.id, first, second).await? {
                Some(base) => (base, second.clone(), pick),
                None => (onto, sha, pick),
            }
        }
        // squashed, rebased or fast-forwarded: what is on the target since
        (Some(onto), _) => (onto, sha, None),
        // merged before that was written down, or imported: its last version
        (None, _) => {
            let Some(diff) = mrdb::latest_diff(&state.db, m.id).await? else { return Ok(None) };
            for sha in [&diff.base_sha, &diff.head_sha] {
                if state.storage.resolve(p.id, sha).await?.is_none() {
                    return Ok(None);
                }
            }
            (diff.base_sha, diff.head_sha, None)
        }
    };
    let linear = state.storage.rev_list(p.id, &base, &head, true).await?.is_empty();
    let pick = pick.unwrap_or_else(|| {
        // its own commits may be on no branch any more
        let fetch = if head == *m.merge_commit_sha.as_deref().unwrap_or_default() {
            String::new()
        } else {
            format!("git fetch origin {} &&\n", mr::head_ref(m.iid))
        };
        match linear {
            true => (format!("{fetch}git cherry-pick -x {base}..{head}"), PICK_ON),
            false => (format!("{fetch}git diff --binary {base} {head} | git apply --3way"), "git commit"),
        }
    });
    Ok(Some(Landed { base, head, linear, pick }))
}

async fn one(
    state: &AppState,
    p: &Project,
    m: &MergeRequest,
    w: &WaitingBackport,
    user: Option<User>,
    brought: &OnceCell<Option<Landed>>,
) -> ApiResult<Result<MergeRequest, Failed>> {
    let Some(user) = user else { return Ok(Err(Failed::because("the account of who asked for it is gone or blocked"))) };
    let principal = match w.as_admin {
        true => Principal::User { user: user.clone(), scopes: None },
        false => Principal::member(user.clone()),
    };
    if !mr::branch_rights(state, &principal, p, &w.branch, false).await? {
        return Ok(Err(Failed::because(format!("you are not allowed to merge into {}", code(&w.branch)))));
    }
    let source = source_branch(m.iid, &w.branch);
    let resumed = match mr::branch_head(state, p.id, &source).await? {
        // an earlier run was cut short after its branch: go on from there
        Some(head) if w.head_sha.as_deref() == Some(head.as_str()) => {
            if !w.pushed {
                let mut tx = state.db.begin().await?;
                if !follow_push(state, &mut tx, &principal, p, w, &source, &head).await? {
                    return Ok(Err(Failed::because(NOT_THEIRS)));
                }
                tx.commit().await?;
            }
            match mrdb::open_exists(&state.db, p.id, &source, &w.branch).await? {
                Some(iid) => Some(reopened(state, &principal, &user, p, w, iid, &head).await?),
                None => None,
            }
        }
        Some(_) => {
            return Ok(Err(Failed::because(format!("the branch {} exists already: delete it, then ask again", code(&source)))));
        }
        None => {
            if let Err(f) = push(state, &principal, &user, p, m, w, brought).await? {
                return Ok(Err(f));
            }
            None
        }
    };
    let opened = match resumed {
        Some(opened) => opened,
        None => {
            let req = mr::CreateMr {
                source_branch: &source,
                target_branch: &w.branch,
                title: short_title(&m.title),
                description: &format!("Backport of !{} to {}.", m.iid, code(&w.branch)),
                draft: false,
                squash: false,
                stack_on: None,
                remove_source_branch: true,
            };
            mr::create(state, &principal, p, req).await?
        }
    };
    dress(state, &principal, p, m, &opened).await;
    Ok(Ok(opened))
}

/// The merge request `iid` an earlier run opened from `head`. Cut short before its first version,
/// it gets that and what follows an opening.
async fn reopened(
    state: &AppState,
    principal: &Principal,
    user: &User,
    p: &Project,
    w: &WaitingBackport,
    iid: i64,
    head: &str,
) -> ApiResult<MergeRequest> {
    let opened = mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    let Some(start) = mr::branch_head(state, p.id, &w.branch).await? else { return Ok(opened) };
    if mr::add_version(state, p.id, opened.id, iid, &start, head).await?.is_none_or(|d| d.version != 1) {
        return Ok(opened);
    }
    let opened = mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    mr::after_open(state, principal, p, user, &opened).await;
    Ok(opened)
}

/// Replay the merge request on `w.branch` and push that as its [`source_branch`], a new one.
async fn push(
    state: &AppState,
    principal: &Principal,
    user: &User,
    p: &Project,
    m: &MergeRequest,
    w: &WaitingBackport,
    brought: &OnceCell<Option<Landed>>,
) -> ApiResult<Result<(), Failed>> {
    let source = source_branch(m.iid, &w.branch);
    crate::services::repo_mirrors::require_write(state, principal, p).await?;
    crate::services::quotas::check_write(state, p.id, 0).await?;
    let Some(Landed { base, head, linear, pick }) = brought.get_or_try_init(|| landed(state, p, m)).await? else {
        return Ok(Err(Failed::because("its commits are not in this repository")));
    };
    let _lock = state.repo_locks.get(p.id).read_owned().await;
    let Some(onto) = mr::branch_head(state, p.id, &w.branch).await? else {
        return Ok(Err(Failed::because("the branch no longer exists")));
    };
    let committer = mr::committer(state);
    // replayed commits are never signed (nobody checked their authors): where unsigned ones are
    // refused, they come as one commit of Forgust's
    let one_by_one = *linear && !forgust_db::push_rules::get(&state.db, p.id).await?.reject_unsigned_commits;
    let replayed = if one_by_one {
        state.storage.rebase(p.id, &onto, base, head, &committer).await
    } else {
        match state.storage.merge_tree(p.id, &onto, head, Some(base)).await {
            Ok(t) if t.clean() => {
                let (message, author) = mr::squash_parts(state, m, &mr::identity(user)).await?;
                state.storage.commit_tree(p.id, &t.tree, std::slice::from_ref(&onto), &message, &author, &committer).await
            }
            Ok(t) => Err(StorageError::Conflict(t.conflicts)),
            Err(e) => Err(e),
        }
    };
    let new = match replayed {
        Ok(new) => new,
        Err(StorageError::Conflict(files)) => {
            return Ok(Err(Failed { why: "there are conflicts".into(), conflict: Some((files, by_hand(&source, &w.branch, pick))) }));
        }
        Err(e) => return Err(e.into()),
    };
    if new == onto || state.storage.changed_paths(p.id, None, &onto, &new).await?.is_empty() {
        return Ok(Err(Failed::because("the branch has these changes already")));
    }
    // the rules a push of that branch meets (server-side ref updates skip the hook)
    let name = format!("refs/heads/{source}");
    let update = crate::hooks::HookUpdate { old: ZERO_OID.into(), new: new.clone(), name: name.clone(), force: false };
    crate::services::edits::allowed(state, principal, p.id, vec![update]).await?;
    forgust_db::bot::backport_head(&state.db, w.id, &new).await?;
    let mut tx = state.db.begin().await?;
    if !follow_push(state, &mut tx, principal, p, w, &source, &new).await? {
        return Ok(Err(Failed::because(NOT_THEIRS)));
    }
    if let Err(e) = state.storage.update_ref(p.id, &name, &new, Some(ZERO_OID)).await {
        return match in_the_way(state, p, &name).await? {
            Some(branch) => Ok(Err(Failed::because(format!(
                "git cannot have the branch {} beside {}: rename that one, then ask again",
                code(&source),
                code(&branch)
            )))),
            None => Err(e.into()),
        };
    }
    tx.commit().await?;
    Ok(Ok(()))
}

/// The branch git cannot have beside the ref `name` of a [`source_branch`]: `backport` and
/// `backport/12` are a file and a folder of the same name.
async fn in_the_way(state: &AppState, p: &Project, name: &str) -> ApiResult<Option<String>> {
    let found = state.storage.ref_targets(p.id, &["refs/heads/backport"]).await?;
    let under = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'));
    Ok(found.into_iter().find(|(n, _)| under(name, n) || under(n, name)).map(|(n, _)| n.trim_start_matches("refs/heads/").to_string()))
}

/// Queue what follows a push for the new branch `source`, once. False when the backport was
/// canceled or taken over meanwhile: `tx` is not to be committed.
async fn follow_push(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    principal: &Principal,
    p: &Project,
    w: &WaitingBackport,
    source: &str,
    head: &str,
) -> ApiResult<bool> {
    if !forgust_db::bot::backport_pushed(&mut *tx, w).await? {
        return Ok(false);
    }
    let update = RefUpdate { old: ZERO_OID.into(), new: head.into(), name: format!("refs/heads/{source}") };
    state.jobs.enqueue(tx, PostReceive::pushed(p.id, vec![update], principal.encode()).request()).await?;
    Ok(true)
}

/// The original's labels and its author as the assignee. It is opened whatever happens here: a
/// failure is logged.
async fn dress(state: &AppState, principal: &Principal, p: &Project, m: &MergeRequest, opened: &MergeRequest) {
    if let Err(e) = copy_labels(state, principal, p, m, opened).await {
        tracing::warn!(project_id = p.id, iid = opened.iid, error = ?e, "bot: backport without its labels");
    }
    if let Some(author) = m.author_id
        && let Err(e) = crate::services::people::set_mr(state, principal, p, opened, Some(&[author]), None).await
    {
        tracing::warn!(project_id = p.id, iid = opened.iid, error = ?e, "bot: backport not assigned");
    }
}

/// All but those that ask for backports, and those the bot's rules put on the original.
async fn copy_labels(state: &AppState, principal: &Principal, p: &Project, m: &MergeRequest, opened: &MergeRequest) -> ApiResult<()> {
    let labels = |id: i64| async move {
        let found = forgust_db::issues::labels_of_mrs(&state.db, &[id]).await?;
        Ok::<Vec<String>, ApiError>(found.into_iter().map(|(_, l)| l.name).collect())
    };
    let ruled: Vec<String> =
        forgust_db::bot::auto_labels(&state.db, m.id).await?.into_iter().filter(|(_, ours)| *ours).map(|(n, _)| n).collect();
    let mut names = labels(opened.id).await?;
    let mut more = labels(m.id).await?;
    more.retain(|n| !n.starts_with(LABEL) && !ruled.contains(n) && !names.contains(n));
    if !more.is_empty() {
        names.append(&mut more);
        mr::set_labels(state, principal, p, opened, &names).await?;
    }
    Ok(())
}

/// As much of a title as a new merge request takes: an edited one may be longer.
fn short_title(title: &str) -> &str {
    title[..title.floor_char_boundary(MAX_TITLE)].trim_end()
}

/// `s` as one word of a shell command.
fn quoted(s: &str) -> String {
    match s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c)) {
        true => s.to_string(),
        false => format!("'{}'", s.replace('\'', r"'\''")),
    }
}

/// Two blocks, each safe to paste whole: the first stops at the conflicts, and nothing is pushed
/// before they are resolved.
fn by_hand(source: &str, target: &str, (pick, go_on): &(String, &str)) -> String {
    let (branch, from) = (quoted(source), quoted(&format!("origin/{target}")));
    format!(
        "```sh\ngit fetch origin &&\ngit switch --no-track -c {branch} {from} &&\n{pick}\n```\n\n\
         Resolve the conflicts and `git add` the files, then:\n\n```sh\n{go_on} &&\ngit push -u origin {branch}\n```"
    )
}

// ---------------------------------------------------------------- what it says

async fn audit(state: &AppState, p: &Project, action: &str, details: Value) {
    match super::account(state).await {
        Ok(bot) => crate::services::write_audit(state, "bot", Some(bot.id), action, Some(("project", p.id)), details, None).await,
        Err(e) => tracing::warn!(project_id = p.id, action, error = ?e, "bot: not audited"),
    }
}

/// A comment of the bot's.
async fn comment(state: &AppState, p: &Project, m: &MergeRequest, body: &str) {
    let written: ApiResult<()> = async {
        let (bot, _) = super::member(state, p).await?;
        mr::add_note(state, &bot, p, m, body, None, None, false).await?;
        Ok(())
    }
    .await;
    if let Err(e) = written {
        tracing::warn!(mr = m.id, error = ?e, "bot: backport comment not added");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_to_do_it_by_hand() {
        assert_eq!(
            by_hand(&source_branch(12, "release/1.2"), "release/1.2", &("git cherry-pick -x abc".into(), PICK_ON)),
            "```sh\ngit fetch origin &&\ngit switch --no-track -c backport/12/release/1.2 origin/release/1.2 &&\n\
             git cherry-pick -x abc\n```\n\nResolve the conflicts and `git add` the files, then:\n\n\
             ```sh\ngit cherry-pick --continue &&\ngit push -u origin backport/12/release/1.2\n```"
        );
        // a branch's name runs nothing where it is pasted
        assert_eq!(quoted("a;$(id)"), "'a;$(id)'");
        assert_eq!(quoted("it's"), r"'it'\''s'");
    }

    #[test]
    fn long_titles_are_cut() {
        assert_eq!(short_title("fix: a"), "fix: a");
        assert_eq!(short_title(&"é".repeat(200)), "é".repeat(127));
    }

    #[test]
    fn files_are_named_and_bounded() {
        let files = (0..MAX_FILES + 2).map(|i| format!("a`{i}")).collect();
        let text = Failed { why: "there are conflicts".into(), conflict: Some((files, "git x".into())) }.text();
        assert!(
            text.starts_with("there are conflicts in:\n\n- `a'0`\n")
                && text.contains("\n- and 2 more\n\nNothing was pushed.")
                && text.ends_with("To do it by hand:\n\ngit x"),
            "{text}"
        );
    }
}
