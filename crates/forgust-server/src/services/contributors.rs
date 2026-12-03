//! The commit rollup behind a project's contributors (FOR-32): commits per
//! author per day of the default branch (authors as its `.mailmap` names
//! them), counted in the background after a push (only the new commits) and
//! from scratch when the history moved (a force push, another default
//! branch) or its `.mailmap` changed; and the release each merged merge
//! request first shipped in. One count at a time per project (the
//! repository's job queue): two would add the same commits twice.

use std::collections::HashMap;

use chrono::DateTime;
use forgust_db::analytics_people::{self as people, DayCommits};
use forgust_storage::CommitStamp;

use crate::events::Event;
use crate::state::AppState;

/// The most commits read in one count: a longer history counts its newest ones.
pub const MAX_COMMITS: usize = 200_000;
/// The most commits read between two releases.
const MAX_RELEASE_COMMITS: usize = 100_000;

/// Queue a count (best effort: the analytics page asks again when none ran).
pub async fn queue(state: &AppState, project_id: i64) {
    let queued = async {
        let mut conn = state.db.acquire().await?;
        state.jobs.enqueue(&mut conn, crate::jobs::RefreshContributors { project_id }.request()).await
    };
    if let Err(e) = queued.await {
        tracing::warn!(project_id, error = %e, "contributors count not queued");
    }
}

/// Commits per (day, email), the name of the newest commit kept.
pub fn by_day(commits: &[CommitStamp]) -> Vec<DayCommits> {
    let mut out: HashMap<(chrono::NaiveDate, String), DayCommits> = HashMap::new();
    for c in commits {
        let Some(at) = DateTime::from_timestamp(c.time, 0) else { continue };
        let email = c.author_email.trim().to_lowercase();
        let day = at.date_naive();
        // newest first: the first name seen is the latest
        out.entry((day, email.clone()))
            .or_insert_with(|| DayCommits { day, email, name: c.author_name.trim().to_string(), commits: 0 })
            .commits += 1;
    }
    let mut rows: Vec<DayCommits> = out.into_values().collect();
    rows.sort_by(|a, b| (a.day, &a.email).cmp(&(b.day, &b.email)));
    rows
}

/// Count the default branch's new commits, then link merge requests to
/// releases, then tell the project's open pages.
pub async fn refresh(state: &AppState, project_id: i64) -> anyhow::Result<()> {
    let Some(p) = forgust_db::projects::find(&state.db, project_id).await? else { return Ok(()) };
    // an error reading the repository fails the job (it is tried again), not the count
    let head = match &p.default_branch {
        Some(b) => state.storage.resolve(p.id, &format!("refs/heads/{b}")).await?,
        None => None,
    };
    // no commit yet: counted all the same (with nothing), so the page does not wait
    let head = head.unwrap_or_default();
    let branch = p.default_branch.clone().unwrap_or_default();
    let before = people::rollup_state(&state.db, p.id).await?;
    let unchanged = before.as_ref().is_some_and(|s| s.branch == branch && s.head_sha == head);
    if !unchanged {
        // what came after the commit counted last; from scratch when it is gone (a force push,
        // another default branch) or cannot be checked
        let from = match &before {
            Some(s) if s.branch == branch && !s.head_sha.is_empty() && !head.is_empty() => {
                state.storage.is_ancestor(p.id, &s.head_sha, &head).await.unwrap_or(false).then(|| s.head_sha.clone())
            }
            _ => None,
        };
        // a `.mailmap` added or changed since names the whole history anew: from scratch too
        let from = match from {
            Some(last) if mailmap_of(state, p.id, &last).await? == mailmap_of(state, p.id, &head).await? => Some(last),
            _ => None,
        };
        let (commits, more) =
            if head.is_empty() { (vec![], false) } else { state.storage.walk(p.id, from.as_deref(), &head, true, MAX_COMMITS).await? };
        let truncated = more || (from.is_some() && before.as_ref().is_some_and(|s| s.truncated));
        let mut tx = state.db.begin().await?;
        if from.is_none() {
            people::clear_rollup(&mut tx, p.id).await?;
        }
        people::add_commits(&mut tx, p.id, &by_day(&commits)).await?;
        people::set_rollup_state(&mut tx, p.id, &branch, &head, truncated).await?;
        tx.commit().await?;
    }
    link_releases(state, p.id).await?;
    state.events.publish(Event::Contributors { project_id: p.id });
    Ok(())
}

/// The `.mailmap` at the top of a commit's tree (its blob), if there is one.
async fn mailmap_of(state: &AppState, project_id: i64, commit: &str) -> anyhow::Result<Option<String>> {
    let root = state.storage.tree(project_id, commit, "").await?;
    Ok(root.into_iter().find(|e| e.name == ".mailmap").map(|e| e.id))
}

/// For each release not looked at yet whose tag is there: the merged merge
/// requests whose merge commit it brings (since the previous release's tag),
/// oldest first, stopping at a release whose tag is not there yet.
async fn link_releases(state: &AppState, project_id: i64) -> anyhow::Result<()> {
    let releases = people::releases_oldest_first(&state.db, project_id).await?;
    if releases.iter().all(|r| r.scanned) {
        return Ok(());
    }
    // every tag at once, peeled to its commit
    let tags: HashMap<String, String> = state
        .storage
        .refs(project_id, "refs/tags/")
        .await?
        .into_iter()
        .filter_map(|t| Some((t.name.strip_prefix("refs/tags/")?.to_string(), t.peeled.unwrap_or(t.target))))
        .collect();
    let mut previous: Option<&String> = None;
    for r in &releases {
        let tag = tags.get(&r.tag_name);
        match (tag, r.scanned) {
            // a tag not pushed yet: the releases after it wait, or they would take its merge requests
            (None, false) => break,
            (Some(t), false) => {
                let (commits, _) = state.storage.walk(project_id, previous.map(String::as_str), t, false, MAX_RELEASE_COMMITS).await?;
                let shas: Vec<String> = commits.into_iter().map(|c| c.id).collect();
                let mut conn = state.db.acquire().await?;
                people::link_release(&mut conn, project_id, r.id, &shas).await?;
            }
            _ => {}
        }
        previous = tag.or(previous);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(email: &str, name: &str, time: i64) -> CommitStamp {
        CommitStamp { id: format!("{time}"), author_name: name.into(), author_email: email.into(), time }
    }

    #[test]
    fn commits_by_day_and_email_with_the_latest_name() {
        let day = 86_400;
        let rows = by_day(&[
            c("Ada@Example.com", "Ada L.", 2 * day + 10),
            c("ada@example.com", "Ada", 2 * day + 5),
            c("bob@x", "Bob", day),
            c("ada@example.com", "Ada", day + 1),
        ]);
        let got: Vec<(String, &str, &str, i32)> =
            rows.iter().map(|r| (r.day.to_string(), r.email.as_str(), r.name.as_str(), r.commits)).collect();
        assert_eq!(
            got,
            [
                ("1970-01-02".into(), "ada@example.com", "Ada", 1),
                ("1970-01-02".into(), "bob@x", "Bob", 1),
                ("1970-01-03".into(), "ada@example.com", "Ada L.", 2)
            ]
        );
    }
}
