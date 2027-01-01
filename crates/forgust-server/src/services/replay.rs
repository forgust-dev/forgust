//! Taking a change to another branch, or undoing it, without a clone: a revert, a cherry-pick, and
//! what the bot's backports share with them.
//!
//! Each is a three-way merge onto the branch: for `from..to`, a cherry-pick merges `to` as if the
//! branch came from `from`; a revert merges `from` as if it came from `to`. So a merge request is
//! undone the same way however it was merged. It comes as one commit on a branch of its own, with
//! a merge request into the one chosen; or on that branch itself, as a push would (`/api/v4`).

use forgust_db::merge_requests::{self as mrdb, MergeRequest};
use forgust_db::projects::Project;
use forgust_storage::{CommitInfo, StorageError, ZERO_OID};
use serde::Serialize;
use serde_json::json;
use utoipa::ToSchema;

use super::mr::{self, MAX_TITLE, short_title};
use super::{code, edits, push_rules};
use crate::auth::Principal;
use crate::auth::authz::{ProjectAction, require_project};
use crate::error::{ApiError, ApiResult};
use crate::jobs::RefUpdate;
use crate::state::AppState;

/// At most this many files named in a comment.
const MAX_FILES: usize = 20;
/// Goes on with a cherry-pick once its conflicts are resolved.
const PICK_ON: &str = "git cherry-pick --continue";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Revert,
    CherryPick,
}

impl How {
    /// The start of the branches it makes.
    fn prefix(self) -> &'static str {
        match self {
            How::Revert => "revert",
            How::CherryPick => "cherry-pick",
        }
    }
}

/// What is asked of a revert or a cherry-pick.
#[derive(Debug, Clone, Copy, Default)]
pub struct Asked<'a> {
    /// The branch it is for.
    pub onto: &'a str,
    /// On that branch itself; else through a merge request into it.
    pub direct: bool,
    /// Only whether it could be done: no branch moves.
    pub dry_run: bool,
    /// The commit's message, in place of the one it would have.
    pub message: Option<&'a str>,
    /// The merge request's branch, in place of the one it would have.
    pub source: Option<&'a str>,
}

/// What a revert or a cherry-pick made.
#[derive(Debug, Serialize, ToSchema)]
pub struct Replayed {
    /// The commit it made.
    pub commit: String,
    /// The branch that commit is on.
    pub branch: String,
    /// The merge request opened from that branch; none when it went straight to the one chosen.
    pub merge_request: Option<i64>,
}

/// One change to undo or to take elsewhere: what is between `from` and `to`.
struct Change {
    from: String,
    to: String,
    /// The commit's message, and what the merge request says, unless asked otherwise.
    message: String,
    title: String,
    description: String,
    /// The branch it is made on, unless asked otherwise: one of its own for each target.
    source: String,
    /// As in [`Landed`].
    pick: (String, &'static str),
}

const REVERT_ON: &str = "git revert --continue";

fn quote_title(title: &str) -> String {
    const AROUND: usize = "Revert \"\"".len();
    let title = title.trim();
    format!("Revert \"{}\"", title[..title.floor_char_boundary(MAX_TITLE - AROUND)].trim_end())
}

/// Revert or cherry-pick one commit (its id, or the name of what is at it); a merge is taken as what
/// it brought to its first parent.
pub async fn commit(state: &AppState, principal: &Principal, p: &Project, how: How, rev: &str, asked: Asked<'_>) -> ApiResult<Replayed> {
    let (_, sha) = edits::commit_of(state, p, Some(rev)).await?;
    let c = state.storage.commits_named(p.id, &[sha.ok_or(ApiError::NotFound)?]).await?.pop().ok_or(ApiError::NotFound)?;
    let change = of_commit(how, &c, asked.onto)?;
    let done = replay(state, principal, p, how, &change, asked).await?.map_err(|f| ApiError::conflict(f.short(asked.onto)))?;
    if !asked.dry_run {
        audit(state, principal, p, how, json!({ "commit": c.id }), asked.onto, &done).await;
    }
    Ok(done)
}

fn of_commit(how: How, c: &CommitInfo, target: &str) -> ApiResult<Change> {
    let Some(parent) = c.parents.first() else {
        return Err(ApiError::bad("the first commit of a repository has nothing before it: it cannot be reverted or cherry-picked"));
    };
    let (sha, short) = (&c.id, &c.id[..8]);
    let merge = c.parents.len() > 1;
    let main = if merge { "-m 1 " } else { "" };
    let (message, title, description, pick) = match how {
        How::Revert => {
            let title = quote_title(&c.subject);
            let undone = if merge { format!(", reversing\nchanges made to {parent}") } else { String::new() };
            (
                format!("{title}\n\nThis reverts commit {sha}{undone}."),
                title,
                format!("Reverts {sha} on {}.", code(target)),
                (format!("git revert {main}{sha}"), REVERT_ON),
            )
        }
        How::CherryPick => {
            let body = if c.body.is_empty() { String::new() } else { format!("\n\n{}", c.body.trim_end()) };
            let title = match short_title(&c.subject) {
                "" => format!("Cherry-pick {short}"),
                t => t.to_string(),
            };
            (
                format!("{}{body}\n\n(cherry picked from commit {sha})", c.subject),
                title,
                format!("Cherry-pick of {sha} to {}.", code(target)),
                (format!("git cherry-pick -x {main}{sha}"), PICK_ON),
            )
        }
    };
    let source = format!("{}/{short}/{target}", how.prefix());
    Ok(Change { from: parent.clone(), to: sha.clone(), message, title, description, source, pick })
}

/// Undo a merged merge request, through another one. Refused with why, and how to do it by hand when
/// it conflicts.
pub(crate) async fn revert_merge_request(
    state: &AppState,
    principal: &Principal,
    p: &Project,
    m: &MergeRequest,
    asked: Asked<'_>,
) -> ApiResult<Result<Replayed, Failed>> {
    if m.state != "merged" {
        return Ok(Err(Failed::because("only a merged merge request can be reverted")));
    }
    // before what is read of it: whoever may not is told so
    require_project(state, principal, ProjectAction::Push, p).await?;
    let Some((from, to, pick)) = brought(state, p, m).await? else {
        return Ok(Err(Failed::because("its commits are not in this repository")));
    };
    let title = quote_title(&m.title);
    let change = Change {
        from,
        to,
        message: format!("{title}\n\nThis reverts merge request !{}.", m.iid),
        title,
        description: format!("Reverts !{} on {}.", m.iid, code(asked.onto)),
        source: format!("revert/{}/{}", m.iid, asked.onto),
        pick,
    };
    let done = match replay(state, principal, p, How::Revert, &change, asked).await? {
        Ok(done) => done,
        Err(f) => return Ok(Err(f)),
    };
    if let Some(iid) = done.merge_request {
        mr::activity(state, m, principal.direct_user().map(|u| u.id), &format!("opened !{iid}, which reverts this")).await;
    }
    audit(state, principal, p, How::Revert, json!({ "merge_request": m.iid }), asked.onto, &done).await;
    Ok(Ok(done))
}

async fn audit(state: &AppState, principal: &Principal, p: &Project, how: How, mut what: serde_json::Value, target: &str, done: &Replayed) {
    what["branch"] = json!(target);
    what["sha"] = json!(done.commit);
    what["opened"] = json!(done.merge_request);
    let action = match how {
        How::Revert => "change_reverted",
        How::CherryPick => "change_cherry_picked",
    };
    super::audit(state, principal, action, Some(("project", p.id)), what, None).await;
}

/// What the target was before `m` was merged and once it was, and the commands that undo it.
/// None: the repository lacks it (imported without its commits).
async fn brought(state: &AppState, p: &Project, m: &MergeRequest) -> ApiResult<Option<(String, String, (String, &'static str))>> {
    let Some(sha) = m.merge_commit_sha.clone() else { return Ok(None) };
    let Some(commit) = state.storage.commits_named(p.id, std::slice::from_ref(&sha)).await?.pop() else { return Ok(None) };
    if let [first, _, ..] = &commit.parents[..] {
        // the merge that brought it, not one of its own commits (its target merged into it, then
        // fast-forwarded): that one's first parent is not the target
        let its_merge = match mrdb::merged_onto(&state.db, m.id).await? {
            Some(onto) => onto == *first,
            None => mrdb::latest_diff(&state.db, m.id).await?.is_some_and(|d| d.head_sha != sha),
        };
        if its_merge {
            return Ok(Some((first.clone(), sha.clone(), (format!("git revert -m 1 {sha}"), REVERT_ON))));
        }
    }
    let Some(Landed { base, head, linear, .. }) = landed(state, p, m).await? else { return Ok(None) };
    let fetch = fetch_of(m, &head);
    let pick = match linear {
        true => (format!("{fetch}git revert {base}..{head}"), REVERT_ON),
        false => (format!("{fetch}git diff --binary {head} {base} | git apply --3way"), "git commit"),
    };
    Ok(Some((base, head, pick)))
}

/// Make the change's commit on the branch asked for, and push it where it goes.
async fn replay(
    state: &AppState,
    principal: &Principal,
    p: &Project,
    how: How,
    change: &Change,
    asked: Asked<'_>,
) -> ApiResult<Result<Replayed, Failed>> {
    let given = |s: Option<&'_ str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let message = given(asked.message).unwrap_or_else(|| change.message.clone());
    if message.len() > edits::MAX_MESSAGE && asked.message.is_some() {
        return Err(ApiError::bad("a commit message has at most 10,000 characters"));
    }
    let source = given(asked.source).unwrap_or_else(|| change.source.clone());
    super::repo_mirrors::require_write(state, principal, p).await?;
    let user = principal.direct_user().ok_or(ApiError::Unauthorized)?;
    super::quotas::check_write(state, p.id, 0).await?;
    let (new, old, branch) = {
        let _lock = state.repo_locks.get(p.id).read_owned().await;
        let Some(head) = mr::branch_head(state, p.id, asked.onto).await? else {
            return Ok(Err(Failed::because(format!("there is no branch {}", code(asked.onto)))));
        };
        if !asked.direct && mr::branch_head(state, p.id, &source).await?.is_some() {
            return Ok(Err(Failed::because(match mrdb::open_exists(&state.db, p.id, &source, asked.onto).await? {
                Some(iid) => format!("!{iid} does it already"),
                None => format!("the branch {} exists already: delete it, then try again", code(&source)),
            })));
        }
        let (theirs, base) = match how {
            How::Revert => (&change.from, &change.to),
            How::CherryPick => (&change.to, &change.from),
        };
        let merged = state.storage.merge_tree(p.id, &head, theirs, Some(base)).await?;
        if !merged.clean() {
            return Ok(Err(Failed::conflicts(merged.conflicts, &source, asked.onto, &change.pick)));
        }
        if state.storage.changed_paths(p.id, None, &head, &merged.tree).await?.is_empty() {
            return Ok(Err(Failed::because(match how {
                How::Revert => "the branch does not have these changes: there is nothing to undo",
                How::CherryPick => "the branch has these changes already",
            })));
        }
        let (parent, committer) = (std::slice::from_ref(&head), mr::committer(state));
        // a cherry-picked commit keeps its author and its date, where the push rules take that
        // author; else it is in the name of whoever asked
        let keeps = match how {
            How::Revert => false,
            How::CherryPick => {
                let rules = forgust_db::push_rules::get(&state.db, p.id).await?;
                let of = state.storage.commit(p.id, &change.to).await?.ok_or(ApiError::NotFound)?;
                push_rules::takes_author(&rules, &of.author.email)
            }
        };
        let new = if keeps {
            state.storage.commit_as(p.id, &merged.tree, parent, &message, &change.to, &committer).await?
        } else {
            state.storage.commit_tree(p.id, &merged.tree, parent, &message, &mr::identity(user), &committer).await?
        };
        let (old, branch) = match asked.direct {
            true => (head, asked.onto.to_string()),
            false => (ZERO_OID.to_string(), source),
        };
        // the rules a push of that branch meets (server-side ref updates skip the hook)
        let name = format!("refs/heads/{branch}");
        let update = crate::hooks::HookUpdate { old: old.clone(), new: new.clone(), name: name.clone(), force: false };
        edits::allowed(state, principal, p.id, vec![update]).await?;
        if asked.dry_run {
            return Ok(Ok(Replayed { commit: new, branch, merge_request: None }));
        }
        match state.storage.update_ref(p.id, &name, &new, Some(&old)).await {
            Ok(()) => {}
            Err(StorageError::RefChanged(_)) => return Ok(Err(Failed::because(format!("{} just changed: try again", code(&branch))))),
            Err(e) => return Err(e.into()),
        }
        (new, old, branch)
    };
    let update = RefUpdate { old, new: new.clone(), name: format!("refs/heads/{branch}") };
    if asked.direct {
        edits::after_push(state, principal, p.id, vec![update]).await?;
        return Ok(Ok(Replayed { commit: new, branch, merge_request: None }));
    }
    let opened = async {
        edits::after_push(state, principal, p.id, vec![update]).await?;
        let req = mr::CreateMr {
            source_branch: &branch,
            target_branch: asked.onto,
            title: &change.title,
            description: &change.description,
            draft: false,
            squash: false,
            stack_on: None,
            remove_source_branch: true,
            generated: true,
        };
        mr::create(state, principal, p, req).await
    };
    match opened.await {
        Ok(m) => Ok(Ok(Replayed { commit: new, branch, merge_request: Some(m.iid) })),
        Err(e) => {
            // nobody asked for that branch by itself, and the next try would find it in its way
            if let Err(e) = edits::delete_branch(state, principal, p, &branch).await {
                tracing::warn!(project = p.id, branch, error = %e, "branch without its merge request not deleted");
            }
            Err(e)
        }
    }
}

/// Why a change was not taken to a branch.
#[derive(Debug)]
pub(crate) struct Failed {
    pub why: String,
    /// The files in conflict, and how to do it by hand.
    pub conflict: Option<(Vec<String>, String)>,
}

impl Failed {
    pub fn conflicts(files: Vec<String>, source: &str, target: &str, pick: &(String, &'static str)) -> Failed {
        Failed { why: "there are conflicts".into(), conflict: Some((files, by_hand(source, target, pick))) }
    }

    pub fn because(why: impl Into<String>) -> Self {
        Failed { why: why.into(), conflict: None }
    }

    /// In one sentence, for the page and the API.
    pub fn short(&self, branch: &str) -> String {
        let Some((files, _)) = &self.conflict else { return self.why.clone() };
        let named = files.iter().take(3).map(|f| code(f)).collect::<Vec<_>>().join(", ");
        let more = if files.len() > 3 { format!(" and {} more", files.len() - 3) } else { String::new() };
        format!("it conflicts with {} in {named}{more}: nothing was pushed", code(branch))
    }

    pub fn files(&self) -> &[String] {
        self.conflict.as_ref().map_or(&[], |(files, _)| files)
    }

    pub fn text(&self) -> String {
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
pub(crate) struct Landed {
    pub base: String,
    pub head: String,
    /// No merge among its commits: they are replayed one by one, else as one.
    pub linear: bool,
    /// The command that picks the same, and the one that goes on once its conflicts are resolved.
    pub pick: (String, &'static str),
}

/// What fetches the commits up to `head` first: a merge request's own may be on no branch any more.
fn fetch_of(m: &MergeRequest, head: &str) -> String {
    match m.merge_commit_sha.as_deref() == Some(head) {
        true => String::new(),
        false => format!("git fetch origin {} &&\n", mr::head_ref(m.iid)),
    }
}

/// None: the repository lacks it (imported without its commits).
pub(crate) async fn landed(state: &AppState, p: &Project, m: &MergeRequest) -> ApiResult<Option<Landed>> {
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
        let fetch = fetch_of(m, &head);
        match linear {
            true => (format!("{fetch}git cherry-pick -x {base}..{head}"), PICK_ON),
            false => (format!("{fetch}git diff --binary {base} {head} | git apply --3way"), "git commit"),
        }
    });
    Ok(Some(Landed { base, head, linear, pick }))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_to_do_it_by_hand() {
        assert_eq!(
            by_hand("backport/12/release/1.2", "release/1.2", &("git cherry-pick -x abc".into(), PICK_ON)),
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
