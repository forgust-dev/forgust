//! Merge requests, their versions, notes and approvals (M3).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgConnection, PgExecutor};

use crate::Result;
use crate::people::UserBrief;

/// Next per-project number for `usage` (`merge_requests`, later `issues`).
pub async fn next_iid(e: impl PgExecutor<'_>, project_id: i64, usage: &str) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO internal_ids (project_id, usage, last_value) VALUES ($1, $2, 1)
         ON CONFLICT (project_id, usage) DO UPDATE SET last_value = internal_ids.last_value + 1
         RETURNING last_value",
        project_id,
        usage
    )
    .fetch_one(e)
    .await
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct MergeRequest {
    pub id: i64,
    pub project_id: i64,
    pub iid: i64,
    pub title: String,
    pub description: String,
    pub author_id: Option<i64>,
    pub author_username: Option<String>,
    pub source_branch: String,
    pub target_branch: String,
    pub state: String,
    pub draft: bool,
    pub squash: bool,
    pub merge_commit_sha: Option<String>,
    pub merged_by: Option<i64>,
    pub merged_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Who opened it on the forge it was imported from, when they have no account here.
    pub imported_author: Option<String>,
    /// The stack it belongs to (ADR-0019).
    pub stack_id: Option<i64>,
    #[serde(skip)]
    pub stack_base_sha: Option<String>,
    /// Who set auto-merge (it merges as them once every check passes).
    pub auto_merge_by: Option<i64>,
    /// merge, squash, fast_forward or rebase
    pub auto_merge_method: Option<String>,
    #[serde(skip)]
    pub auto_merge_sha: Option<String>,
    pub auto_merge_remove_source: bool,
    /// The target it was set for: a different target cancels it.
    #[serde(skip)]
    pub auto_merge_target: Option<String>,
    /// Delete the source branch when merging (the merge box's default).
    pub remove_source_branch: bool,
    pub milestone_id: Option<i64>,
    pub milestone_title: Option<String>,
}

pub struct NewMergeRequest<'a> {
    pub project_id: i64,
    pub iid: i64,
    pub title: &'a str,
    pub description: &'a str,
    pub author_id: i64,
    pub source_branch: &'a str,
    pub target_branch: &'a str,
    pub draft: bool,
    pub squash: bool,
    pub remove_source_branch: bool,
}

pub async fn insert(e: impl PgExecutor<'_>, m: NewMergeRequest<'_>) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO merge_requests (project_id, iid, title, description, author_id, source_branch, target_branch, draft, squash,
                                     remove_source_branch)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id",
        m.project_id,
        m.iid,
        m.title,
        m.description,
        m.author_id,
        m.source_branch,
        m.target_branch,
        m.draft,
        m.squash,
        m.remove_source_branch
    )
    .fetch_one(e)
    .await
}

pub async fn find(e: impl PgExecutor<'_>, project_id: i64, iid: i64) -> Result<Option<MergeRequest>> {
    sqlx::query_as!(
        MergeRequest,
        r#"SELECT m.id, m.project_id, m.iid, m.title, m.description, m.author_id, u.username AS "author_username?",
                  m.source_branch, m.target_branch, m.state, m.draft, m.squash, m.merge_commit_sha, m.merged_by,
                  m.merged_at, m.closed_at, m.created_at, m.updated_at, m.imported_author, m.stack_id, m.stack_base_sha,
                  m.auto_merge_by, m.auto_merge_method, m.auto_merge_sha, m.auto_merge_remove_source, m.auto_merge_target, m.remove_source_branch,
                  m.milestone_id, ms.title AS "milestone_title?"
           FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id LEFT JOIN milestones ms ON ms.id = m.milestone_id
           WHERE m.project_id = $1 AND m.iid = $2"#,
        project_id,
        iid
    )
    .fetch_optional(e)
    .await
}

/// The open ones among these, the list's order aside.
pub async fn opened_by_iids(e: impl PgExecutor<'_>, project_id: i64, iids: &[i64]) -> Result<Vec<MergeRequest>> {
    sqlx::query_as!(
        MergeRequest,
        r#"SELECT m.id, m.project_id, m.iid, m.title, m.description, m.author_id, u.username AS "author_username?",
                  m.source_branch, m.target_branch, m.state, m.draft, m.squash, m.merge_commit_sha, m.merged_by,
                  m.merged_at, m.closed_at, m.created_at, m.updated_at, m.imported_author, m.stack_id, m.stack_base_sha,
                  m.auto_merge_by, m.auto_merge_method, m.auto_merge_sha, m.auto_merge_remove_source, m.auto_merge_target, m.remove_source_branch,
                  m.milestone_id, ms.title AS "milestone_title?"
           FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id LEFT JOIN milestones ms ON ms.id = m.milestone_id
           WHERE m.project_id = $1 AND m.iid = ANY($2) AND m.state = 'opened'"#,
        project_id,
        iids
    )
    .fetch_all(e)
    .await
}

pub async fn find_by_id(e: impl PgExecutor<'_>, id: i64) -> Result<Option<MergeRequest>> {
    sqlx::query_as!(
        MergeRequest,
        r#"SELECT m.id, m.project_id, m.iid, m.title, m.description, m.author_id, u.username AS "author_username?",
                  m.source_branch, m.target_branch, m.state, m.draft, m.squash, m.merge_commit_sha, m.merged_by,
                  m.merged_at, m.closed_at, m.created_at, m.updated_at, m.imported_author, m.stack_id, m.stack_base_sha,
                  m.auto_merge_by, m.auto_merge_method, m.auto_merge_sha, m.auto_merge_remove_source, m.auto_merge_target, m.remove_source_branch,
                  m.milestone_id, ms.title AS "milestone_title?"
           FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id LEFT JOIN milestones ms ON ms.id = m.milestone_id
           WHERE m.id = $1"#,
        id
    )
    .fetch_optional(e)
    .await
}

/// `state` = opened / closed / merged / all.
pub async fn list(
    e: impl PgExecutor<'_>,
    project_id: i64,
    state: &str,
    search: &str,
    people: PeopleFilter<'_>,
    limit: i64,
    offset: i64,
) -> Result<Vec<MergeRequest>> {
    sqlx::query_as!(
        MergeRequest,
        r#"SELECT m.id, m.project_id, m.iid, m.title, m.description, m.author_id, u.username AS "author_username?",
                  m.source_branch, m.target_branch, m.state, m.draft, m.squash, m.merge_commit_sha, m.merged_by,
                  m.merged_at, m.closed_at, m.created_at, m.updated_at, m.imported_author, m.stack_id, m.stack_base_sha,
                  m.auto_merge_by, m.auto_merge_method, m.auto_merge_sha, m.auto_merge_remove_source, m.auto_merge_target, m.remove_source_branch,
                  m.milestone_id, ms.title AS "milestone_title?"
           FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id LEFT JOIN milestones ms ON ms.id = m.milestone_id
           WHERE m.project_id = $1 AND ($2 = 'all' OR m.state = $2)
             AND ($3 = '' OR strpos(lower(m.title), lower($3)) > 0 OR strpos(lower(m.source_branch), lower($3)) > 0
                  OR m.iid::text = $3 OR ('!' || m.iid::text) = $3)
             AND ($6::bigint IS NULL OR m.author_id = $6)
             AND ($7::bigint IS NULL OR EXISTS (SELECT 1 FROM merge_request_assignees a WHERE a.merge_request_id = m.id AND a.user_id = $7))
             AND ($8::bigint IS NULL OR EXISTS (SELECT 1 FROM merge_request_reviewers r WHERE r.merge_request_id = m.id AND r.user_id = $8))
             AND ($9::bigint IS NULL OR ($9 = 0 AND m.milestone_id IS NULL) OR m.milestone_id = $9)
             AND ($10::text IS NULL OR EXISTS (SELECT 1 FROM merge_request_labels ml JOIN labels l ON l.id = ml.label_id
                                               WHERE ml.merge_request_id = m.id AND l.name = $10))
           ORDER BY m.updated_at DESC LIMIT $4 OFFSET $5"#,
        project_id,
        state,
        search,
        limit,
        offset,
        people.author_id,
        people.assignee_id,
        people.reviewer_id,
        people.milestone_id,
        people.label
    )
    .fetch_all(e)
    .await
}

/// Filters on the people of an MR, its milestone and its labels; `None` matches anyone.
#[derive(Debug, Default, Clone, Copy)]
pub struct PeopleFilter<'a> {
    pub author_id: Option<i64>,
    pub assignee_id: Option<i64>,
    pub reviewer_id: Option<i64>,
    /// On this milestone (`Some(0)`: on none).
    pub milestone_id: Option<i64>,
    /// With this label (its name).
    pub label: Option<&'a str>,
}

/// An open merge request and who is around it: as little as it takes to say whose turn it is, for all of a project's at once.
#[derive(Debug, Clone)]
pub struct OpenOne {
    pub id: i64,
    pub iid: i64,
    pub draft: bool,
    pub author_id: Option<i64>,
    pub target_branch: String,
    pub assignees: Vec<i64>,
    /// Those asked for a review, and those who approved it without being asked.
    pub reviewers: Vec<i64>,
}

/// A project's open merge requests, the last updated first, with `list`'s filters; `among`: those alone, by their ids.
pub async fn open_ones(
    e: impl PgExecutor<'_>,
    project_id: i64,
    search: &str,
    people: PeopleFilter<'_>,
    among: Option<&[i64]>,
    limit: i64,
) -> Result<Vec<OpenOne>> {
    sqlx::query_as!(
        OpenOne,
        r#"SELECT m.id, m.iid, m.draft, m.author_id, m.target_branch,
                  ARRAY(SELECT a.user_id FROM merge_request_assignees a WHERE a.merge_request_id = m.id) AS "assignees!",
                  ARRAY(SELECT r.user_id FROM merge_request_reviewers r WHERE r.merge_request_id = m.id
                        UNION SELECT v.user_id FROM approvals v WHERE v.merge_request_id = m.id) AS "reviewers!"
           FROM merge_requests m
           WHERE m.project_id = $1 AND m.state = 'opened'
             AND ($2 = '' OR strpos(lower(m.title), lower($2)) > 0 OR strpos(lower(m.source_branch), lower($2)) > 0
                  OR m.iid::text = $2 OR ('!' || m.iid::text) = $2)
             AND ($4::bigint IS NULL OR m.author_id = $4)
             AND ($5::bigint IS NULL OR EXISTS (SELECT 1 FROM merge_request_assignees a WHERE a.merge_request_id = m.id AND a.user_id = $5))
             AND ($6::bigint IS NULL OR EXISTS (SELECT 1 FROM merge_request_reviewers r WHERE r.merge_request_id = m.id AND r.user_id = $6))
             AND ($7::bigint IS NULL OR ($7 = 0 AND m.milestone_id IS NULL) OR m.milestone_id = $7)
             AND ($8::text IS NULL OR EXISTS (SELECT 1 FROM merge_request_labels ml JOIN labels l ON l.id = ml.label_id
                                              WHERE ml.merge_request_id = m.id AND l.name = $8))
             AND ($9::bigint[] IS NULL OR m.id = ANY($9))
           ORDER BY m.updated_at DESC, m.id DESC LIMIT $3"#,
        project_id,
        search,
        limit,
        people.author_id,
        people.assignee_id,
        people.reviewer_id,
        people.milestone_id,
        people.label,
        among
    )
    .fetch_all(e)
    .await
}

/// The open ones among these, in no order.
pub async fn opened_by_ids(e: impl PgExecutor<'_>, ids: &[i64]) -> Result<Vec<MergeRequest>> {
    sqlx::query_as!(
        MergeRequest,
        r#"SELECT m.id, m.project_id, m.iid, m.title, m.description, m.author_id, u.username AS "author_username?",
                  m.source_branch, m.target_branch, m.state, m.draft, m.squash, m.merge_commit_sha, m.merged_by,
                  m.merged_at, m.closed_at, m.created_at, m.updated_at, m.imported_author, m.stack_id, m.stack_base_sha,
                  m.auto_merge_by, m.auto_merge_method, m.auto_merge_sha, m.auto_merge_remove_source, m.auto_merge_target, m.remove_source_branch,
                  m.milestone_id, ms.title AS "milestone_title?"
           FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id LEFT JOIN milestones ms ON ms.id = m.milestone_id
           WHERE m.id = ANY($1) AND m.state = 'opened'"#,
        ids
    )
    .fetch_all(e)
    .await
}

/// Open MRs whose source branch is `branch` (to add a version after a push).
pub async fn open_with_source(e: impl PgExecutor<'_>, project_id: i64, branch: &str) -> Result<Vec<MergeRequest>> {
    sqlx::query_as!(
        MergeRequest,
        r#"SELECT m.id, m.project_id, m.iid, m.title, m.description, m.author_id, u.username AS "author_username?",
                  m.source_branch, m.target_branch, m.state, m.draft, m.squash, m.merge_commit_sha, m.merged_by,
                  m.merged_at, m.closed_at, m.created_at, m.updated_at, m.imported_author, m.stack_id, m.stack_base_sha,
                  m.auto_merge_by, m.auto_merge_method, m.auto_merge_sha, m.auto_merge_remove_source, m.auto_merge_target, m.remove_source_branch,
                  m.milestone_id, ms.title AS "milestone_title?"
           FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id LEFT JOIN milestones ms ON ms.id = m.milestone_id
           WHERE m.project_id = $1 AND m.source_branch = $2 AND m.state = 'opened'"#,
        project_id,
        branch
    )
    .fetch_all(e)
    .await
}

pub async fn open_exists(e: impl PgExecutor<'_>, project_id: i64, source: &str, target: &str) -> Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT iid FROM merge_requests WHERE project_id = $1 AND source_branch = $2 AND target_branch = $3 AND state = 'opened'",
        project_id,
        source,
        target
    )
    .fetch_optional(e)
    .await
}

pub async fn update_details(
    e: impl PgExecutor<'_>,
    id: i64,
    title: &str,
    description: &str,
    draft: bool,
    target_branch: &str,
) -> Result<()> {
    sqlx::query!(
        "UPDATE merge_requests SET title = $2, description = $3, draft = $4, target_branch = $5, updated_at = now() WHERE id = $1",
        id,
        title,
        description,
        draft,
        target_branch
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Another title and description for an open merge request, if they are still
/// `was` (title, description): what someone wrote meanwhile is not lost.
pub async fn replace_text(e: impl PgExecutor<'_>, id: i64, was: (&str, &str), title: &str, description: &str) -> Result<bool> {
    Ok(sqlx::query!(
        "UPDATE merge_requests SET title = $4, description = $5, updated_at = now()
          WHERE id = $1 AND state = 'opened' AND title = $2 AND description = $3",
        id,
        was.0,
        was.1,
        title,
        description
    )
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

pub async fn set_state(e: impl PgExecutor<'_>, id: i64, state: &str) -> Result<()> {
    sqlx::query!(
        "UPDATE merge_requests SET state = $2, closed_at = CASE WHEN $2 = 'closed' THEN now() ELSE NULL END, updated_at = now(),
                auto_merge_by = CASE WHEN $2 = 'opened' THEN auto_merge_by END WHERE id = $1",
        id,
        state
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Merged: its target went from `onto` to `sha`.
pub async fn set_merged(e: impl PgExecutor<'_>, id: i64, onto: &str, sha: &str, by: i64) -> Result<()> {
    sqlx::query!(
        "UPDATE merge_requests SET state = 'merged', merge_commit_sha = $2, merged_by = $3, merged_at = now(), updated_at = now(),
                auto_merge_by = NULL, auto_merge_method = NULL, auto_merge_sha = NULL, merged_onto = $4 WHERE id = $1",
        id,
        sha,
        by,
        onto
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Where its target was when it was merged; None when it was not written down (merged before, or imported).
pub async fn merged_onto(e: impl PgExecutor<'_>, id: i64) -> Result<Option<String>> {
    Ok(sqlx::query_scalar!("SELECT merged_onto FROM merge_requests WHERE id = $1", id).fetch_optional(e).await?.flatten())
}

pub async fn touch(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("UPDATE merge_requests SET updated_at = now() WHERE id = $1", id).execute(e).await?;
    Ok(())
}

// ------------------------------------------------------------------ versions

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct MrDiff {
    pub id: i64,
    pub version: i32,
    pub base_sha: String,
    pub start_sha: String,
    pub head_sha: String,
    pub commits_count: i32,
    pub files_count: i32,
    pub additions: i32,
    pub deletions: i32,
    pub created_at: DateTime<Utc>,
}

pub struct NewDiff<'a> {
    pub base_sha: &'a str,
    pub start_sha: &'a str,
    pub head_sha: &'a str,
    pub commits_count: i32,
    pub files_count: i32,
    pub additions: i32,
    pub deletions: i32,
}

/// Add the next version (numbering is per MR; the caller holds the MR row lock).
/// The MR's next version. `at`: when it was made (imports keep the source's
/// time); none is now.
pub async fn add_diff(conn: &mut PgConnection, mr_id: i64, d: NewDiff<'_>, at: Option<DateTime<Utc>>) -> Result<MrDiff> {
    sqlx::query_as!(
        MrDiff,
        "INSERT INTO merge_request_diffs (merge_request_id, version, base_sha, start_sha, head_sha, commits_count, files_count, additions,
                                          deletions, created_at)
         VALUES ($1, coalesce((SELECT max(version) FROM merge_request_diffs WHERE merge_request_id = $1), 0) + 1, $2, $3, $4, $5, $6, $7, $8,
                 coalesce($9, now()))
         RETURNING id, version, base_sha, start_sha, head_sha, commits_count, files_count, additions, deletions, created_at",
        mr_id,
        d.base_sha,
        d.start_sha,
        d.head_sha,
        d.commits_count,
        d.files_count,
        d.additions,
        d.deletions,
        at
    )
    .fetch_one(&mut *conn)
    .await
}

pub async fn diffs(e: impl PgExecutor<'_>, mr_id: i64) -> Result<Vec<MrDiff>> {
    sqlx::query_as!(
        MrDiff,
        "SELECT id, version, base_sha, start_sha, head_sha, commits_count, files_count, additions, deletions, created_at
         FROM merge_request_diffs WHERE merge_request_id = $1 ORDER BY version DESC",
        mr_id
    )
    .fetch_all(e)
    .await
}

pub async fn latest_diff(e: impl PgExecutor<'_>, mr_id: i64) -> Result<Option<MrDiff>> {
    sqlx::query_as!(
        MrDiff,
        "SELECT id, version, base_sha, start_sha, head_sha, commits_count, files_count, additions, deletions, created_at
         FROM merge_request_diffs WHERE merge_request_id = $1 ORDER BY version DESC LIMIT 1",
        mr_id
    )
    .fetch_optional(e)
    .await
}

/// The latest diff of each of several MRs: `(mr_id, diff)` (lists).
pub async fn latest_diffs(e: impl PgExecutor<'_>, mr_ids: &[i64]) -> Result<Vec<(i64, MrDiff)>> {
    let rows = sqlx::query!(
        "SELECT DISTINCT ON (merge_request_id) merge_request_id, id, version, base_sha, start_sha, head_sha, commits_count, files_count, additions, deletions, created_at
         FROM merge_request_diffs WHERE merge_request_id = ANY($1) ORDER BY merge_request_id, version DESC",
        mr_ids
    )
    .fetch_all(e)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                r.merge_request_id,
                MrDiff {
                    id: r.id,
                    version: r.version,
                    base_sha: r.base_sha,
                    start_sha: r.start_sha,
                    head_sha: r.head_sha,
                    commits_count: r.commits_count,
                    files_count: r.files_count,
                    additions: r.additions,
                    deletions: r.deletions,
                    created_at: r.created_at,
                },
            )
        })
        .collect())
}

/// Someone who took part in reviewing a merged MR, with the ends of its latest version.
#[derive(Debug, Clone)]
pub struct ReviewedBy {
    pub mr_id: i64,
    pub base_sha: String,
    pub head_sha: String,
    pub username: String,
    pub name: String,
    /// When they last approved, reviewed or commented there.
    pub at: DateTime<Utc>,
}

/// Who reviewed the latest `limit` MRs merged since `since`: approved, reviewed or commented
/// (internal notes left out), other than their author, and people, not bots. One row per MR and
/// person (the Smart View's people to ask).
pub async fn reviewed_since(e: impl PgExecutor<'_>, project_id: i64, since: DateTime<Utc>, limit: i64) -> Result<Vec<ReviewedBy>> {
    sqlx::query_as!(
        ReviewedBy,
        r#"WITH merged AS (
               SELECT id, author_id FROM merge_requests
               WHERE project_id = $1 AND state = 'merged' AND merged_at >= $2
               ORDER BY merged_at DESC LIMIT $3
           ),
           took_part AS (
               SELECT merge_request_id, user_id, created_at AS at FROM approvals
               WHERE merge_request_id IN (SELECT id FROM merged)
               UNION ALL
               SELECT merge_request_id, user_id, updated_at FROM merge_request_reviewers
               WHERE merge_request_id IN (SELECT id FROM merged) AND state <> 'unreviewed'
               UNION ALL
               SELECT merge_request_id, author_id, created_at FROM notes
               WHERE merge_request_id IN (SELECT id FROM merged) AND NOT system AND NOT internal AND author_id IS NOT NULL
           )
           SELECT d.merge_request_id AS "mr_id!", d.base_sha AS "base_sha!", d.head_sha AS "head_sha!",
                  u.username AS "username!", u.name AS "name!", max(t.at) AS "at!"
           FROM took_part t
           JOIN merged m ON m.id = t.merge_request_id
           JOIN users u ON u.id = t.user_id AND u.user_type = 'human'
           JOIN LATERAL (
               SELECT merge_request_id, base_sha, head_sha FROM merge_request_diffs
               WHERE merge_request_id = m.id ORDER BY version DESC LIMIT 1
           ) d ON true
           WHERE t.user_id IS DISTINCT FROM m.author_id
           GROUP BY d.merge_request_id, d.base_sha, d.head_sha, u.id, u.username, u.name
           ORDER BY d.merge_request_id, u.username"#,
        project_id,
        since,
        limit
    )
    .fetch_all(e)
    .await
}

/// Lock the MR row for the rest of the transaction (versions, merges).
pub async fn lock(conn: &mut PgConnection, mr_id: i64) -> Result<()> {
    sqlx::query!("SELECT id FROM merge_requests WHERE id = $1 FOR UPDATE", mr_id).fetch_one(&mut *conn).await?;
    Ok(())
}

/// Serialize the MR's state changes (merge, close, reopen) for the rest of the
/// transaction. An advisory lock rather than the row's: a merge holds it while
/// git works and other code updates the row meanwhile (stack, versions).
pub async fn lock_state(conn: &mut PgConnection, mr_id: i64) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(format!("mr-state:{mr_id}")).execute(&mut *conn).await?;
    Ok(())
}

/// Hold a stack for the rest of the transaction: a merge does, while it moves the layers above
/// it. Taken after [`lock_state`], never before.
pub async fn lock_stack(conn: &mut PgConnection, stack_id: i64) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(format!("mr-stack:{stack_id}")).execute(&mut *conn).await?;
    Ok(())
}

// ------------------------------------------------------------------ notes

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Note {
    pub id: i64,
    pub merge_request_id: i64,
    pub author_id: Option<i64>,
    pub author_username: Option<String>,
    pub author_name: Option<String>,
    pub parent_id: Option<i64>,
    pub body: String,
    pub system: bool,
    pub diff_id: Option<i64>,
    pub base_sha: Option<String>,
    pub start_sha: Option<String>,
    pub head_sha: Option<String>,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub old_line: Option<i32>,
    pub new_line: Option<i32>,
    pub resolved_by: Option<i64>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub imported_author: Option<String>,
    /// The commit that applied this note's suggested change.
    pub suggestion_applied_sha: Option<String>,
    /// A comment on several lines: where they start (old_line / new_line end them).
    pub start_old_line: Option<i32>,
    pub start_new_line: Option<i32>,
    /// A review verdict that came with this comment: `requested_changes`.
    pub review: Option<String>,
    /// Written by a bot (an AI review, Renovate, a token's bot), not a person.
    pub author_bot: bool,
    /// Seen only by the project's Reporters and up.
    pub internal: bool,
}

/// Make a comment the one a review verdict came with.
pub async fn set_note_review(e: impl PgExecutor<'_>, note_id: i64, review: &str) -> Result<()> {
    sqlx::query!("UPDATE notes SET review = $2 WHERE id = $1", note_id, review).execute(e).await?;
    Ok(())
}

#[derive(Default)]
pub struct Position<'a> {
    pub diff_id: Option<i64>,
    pub base_sha: Option<&'a str>,
    pub start_sha: Option<&'a str>,
    pub head_sha: Option<&'a str>,
    pub old_path: Option<&'a str>,
    pub new_path: Option<&'a str>,
    pub old_line: Option<i32>,
    pub new_line: Option<i32>,
    pub start_old_line: Option<i32>,
    pub start_new_line: Option<i32>,
}

/// A note; an `internal` one is for Reporters and up.
#[expect(clippy::too_many_arguments)]
pub async fn add_note(
    e: impl PgExecutor<'_>,
    mr_id: i64,
    author: Option<i64>,
    parent: Option<i64>,
    body: &str,
    system: bool,
    internal: bool,
    pos: Position<'_>,
) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO notes (merge_request_id, author_id, parent_id, body, system, internal, diff_id, base_sha, start_sha, head_sha,
                            old_path, new_path, old_line, new_line, start_old_line, start_new_line)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16) RETURNING id",
        mr_id,
        author,
        parent,
        body,
        system,
        internal,
        pos.diff_id,
        pos.base_sha,
        pos.start_sha,
        pos.head_sha,
        pos.old_path,
        pos.new_path,
        pos.old_line,
        pos.new_line,
        pos.start_old_line,
        pos.start_new_line
    )
    .fetch_one(e)
    .await
}

/// A merge request's notes; internal ones only `with_internal` (for Reporters and up).
pub async fn notes(e: impl PgExecutor<'_>, mr_id: i64, with_internal: bool) -> Result<Vec<Note>> {
    sqlx::query_as!(
        Note,
        r#"SELECT n.id, n.merge_request_id, n.author_id, u.username AS "author_username?", u.name AS "author_name?",
                  n.parent_id, n.body, n.system, n.diff_id, n.base_sha, n.start_sha, n.head_sha, n.old_path, n.new_path,
                  n.old_line, n.new_line, n.resolved_by, n.resolved_at, n.created_at, n.updated_at, n.imported_author,
                  n.suggestion_applied_sha, n.start_old_line, n.start_new_line, n.review,
                  coalesce(u.user_type <> 'human', false) AS "author_bot!", n.internal
           FROM notes n LEFT JOIN users u ON u.id = n.author_id
           WHERE n.merge_request_id = $1 AND ($2 OR NOT n.internal) ORDER BY n.id"#,
        mr_id,
        with_internal
    )
    .fetch_all(e)
    .await
}

pub async fn note(e: impl PgExecutor<'_>, mr_id: i64, id: i64) -> Result<Option<Note>> {
    sqlx::query_as!(
        Note,
        r#"SELECT n.id, n.merge_request_id, n.author_id, u.username AS "author_username?", u.name AS "author_name?",
                  n.parent_id, n.body, n.system, n.diff_id, n.base_sha, n.start_sha, n.head_sha, n.old_path, n.new_path,
                  n.old_line, n.new_line, n.resolved_by, n.resolved_at, n.created_at, n.updated_at, n.imported_author,
                  n.suggestion_applied_sha, n.start_old_line, n.start_new_line, n.review,
                  coalesce(u.user_type <> 'human', false) AS "author_bot!", n.internal
           FROM notes n LEFT JOIN users u ON u.id = n.author_id
           WHERE n.merge_request_id = $1 AND n.id = $2"#,
        mr_id,
        id
    )
    .fetch_optional(e)
    .await
}

pub async fn edit_note(e: impl PgExecutor<'_>, id: i64, body: &str) -> Result<()> {
    sqlx::query!("UPDATE notes SET body = $2, updated_at = now() WHERE id = $1", id, body).execute(e).await?;
    Ok(())
}

pub async fn delete_note(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM notes WHERE id = $1", id).execute(e).await?;
    Ok(())
}

/// Resolve or reopen a thread (its first note).
pub async fn set_resolved(e: impl PgExecutor<'_>, id: i64, by: Option<i64>) -> Result<()> {
    sqlx::query!(
        "UPDATE notes SET resolved_by = $2, resolved_at = CASE WHEN $2::bigint IS NULL THEN NULL ELSE now() END WHERE id = $1",
        id,
        by
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Unresolved threads that started on a diff line or as discussions (not system
/// notes); internal ones only `with_internal`, so the count names nothing hidden.
pub async fn unresolved_threads(e: impl PgExecutor<'_>, mr_id: i64, with_internal: bool) -> Result<i64> {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM notes
           WHERE merge_request_id = $1 AND parent_id IS NULL AND NOT system AND head_sha IS NOT NULL AND resolved_at IS NULL
             AND ($2 OR NOT internal)"#,
        mr_id,
        with_internal
    )
    .fetch_one(e)
    .await
}

/// Users who wrote in the MR (for notifications).
pub async fn participants(e: impl PgExecutor<'_>, mr_id: i64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        r#"SELECT DISTINCT u AS "u!" FROM (
               SELECT author_id AS u FROM merge_requests WHERE id = $1
               UNION SELECT author_id FROM notes WHERE merge_request_id = $1 AND NOT system
               UNION SELECT user_id FROM approvals WHERE merge_request_id = $1
               UNION SELECT user_id FROM merge_request_assignees WHERE merge_request_id = $1
               UNION SELECT user_id FROM merge_request_reviewers WHERE merge_request_id = $1
           ) x WHERE u IS NOT NULL"#,
        mr_id
    )
    .fetch_all(e)
    .await
}

// ------------------------------------------------------------------ approvals

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ApprovalRule {
    pub id: i64,
    pub name: String,
    pub approvals_required: i16,
    pub min_access_level: i16,
}

pub async fn rules(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<ApprovalRule>> {
    sqlx::query_as!(
        ApprovalRule,
        "SELECT id, name, approvals_required, min_access_level FROM approval_rules WHERE project_id = $1 ORDER BY name",
        project_id
    )
    .fetch_all(e)
    .await
}

pub async fn upsert_rule(e: impl PgExecutor<'_>, project_id: i64, name: &str, required: i16, min_level: i16) -> Result<()> {
    sqlx::query!(
        "INSERT INTO approval_rules (project_id, name, approvals_required, min_access_level) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id, name) DO UPDATE SET approvals_required = EXCLUDED.approvals_required,
             min_access_level = EXCLUDED.min_access_level",
        project_id,
        name,
        required,
        min_level
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete_rule(e: impl PgExecutor<'_>, project_id: i64, id: i64) -> Result<bool> {
    Ok(sqlx::query!("DELETE FROM approval_rules WHERE id = $1 AND project_id = $2", id, project_id).execute(e).await?.rows_affected() > 0)
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Approval {
    pub user_id: i64,
    pub username: String,
    pub name: String,
    /// The approver's current role on the project.
    pub access_level: i16,
    pub created_at: DateTime<Utc>,
}

pub async fn approvals(e: impl PgExecutor<'_>, mr_id: i64, project_id: i64) -> Result<Vec<Approval>> {
    sqlx::query_as!(
        Approval,
        r#"SELECT a.user_id, u.username, u.name, coalesce(pa.access_level, 0)::smallint AS "access_level!", a.created_at
           FROM approvals a JOIN users u ON u.id = a.user_id
           LEFT JOIN project_authorizations pa ON pa.user_id = a.user_id AND pa.project_id = $2
           WHERE a.merge_request_id = $1 ORDER BY a.created_at"#,
        mr_id,
        project_id
    )
    .fetch_all(e)
    .await
}

/// Who approved each of several merge requests, by username: `(mr_id, username)` (lists).
pub async fn approvers(e: impl PgExecutor<'_>, mr_ids: &[i64]) -> Result<Vec<(i64, String)>> {
    let rows = sqlx::query!(
        "SELECT a.merge_request_id, u.username FROM approvals a JOIN users u ON u.id = a.user_id
          WHERE a.merge_request_id = ANY($1) ORDER BY a.merge_request_id, a.created_at",
        mr_ids
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.merge_request_id, r.username)).collect())
}

/// Whether the approval is new (not one the person had already given).
pub async fn approve(e: impl PgExecutor<'_>, mr_id: i64, user_id: i64) -> Result<bool> {
    Ok(sqlx::query!("INSERT INTO approvals (merge_request_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING", mr_id, user_id)
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

pub async fn unapprove(e: impl PgExecutor<'_>, mr_id: i64, user_id: i64) -> Result<bool> {
    Ok(sqlx::query!("DELETE FROM approvals WHERE merge_request_id = $1 AND user_id = $2", mr_id, user_id).execute(e).await?.rows_affected()
        > 0)
}

/// Approvals are reset when new commits arrive (documented in the API): a reviewer who had approved
/// is one who reviewed, as when they take their approval back.
pub async fn reset_approvals(e: impl PgExecutor<'_>, mr_id: i64) -> Result<()> {
    sqlx::query!(
        "WITH gone AS (DELETE FROM approvals WHERE merge_request_id = $1)
         UPDATE merge_request_reviewers SET state = 'reviewed' WHERE merge_request_id = $1 AND state = 'approved'",
        mr_id
    )
    .execute(e)
    .await?;
    Ok(())
}

// ------------------------------------------------------------------ imports

/// A merge request as it was on the source forge (number, state and dates kept).
pub struct ImportedMergeRequest<'a> {
    pub project_id: i64,
    pub iid: i64,
    pub title: &'a str,
    pub description: &'a str,
    pub author_id: Option<i64>,
    pub imported_author: Option<&'a str>,
    pub source_branch: &'a str,
    pub target_branch: &'a str,
    pub state: &'a str,
    pub draft: bool,
    pub squash: bool,
    pub merge_commit_sha: Option<&'a str>,
    pub merged_by: Option<i64>,
    pub merged_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub milestone_id: Option<i64>,
}

pub async fn insert_imported(e: impl PgExecutor<'_>, m: ImportedMergeRequest<'_>) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO merge_requests (project_id, iid, title, description, author_id, imported_author, source_branch, target_branch,
                                     state, draft, squash, merge_commit_sha, merged_by, merged_at, closed_at, created_at, updated_at,
                                     milestone_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18) RETURNING id",
        m.project_id,
        m.iid,
        m.title,
        m.description,
        m.author_id,
        m.imported_author,
        m.source_branch,
        m.target_branch,
        m.state,
        m.draft,
        m.squash,
        m.merge_commit_sha,
        m.merged_by,
        m.merged_at,
        m.closed_at,
        m.created_at,
        m.updated_at,
        m.milestone_id
    )
    .fetch_one(e)
    .await
}

pub struct ImportedNote<'a> {
    pub merge_request_id: i64,
    pub author_id: Option<i64>,
    pub imported_author: Option<&'a str>,
    pub parent_id: Option<i64>,
    pub body: &'a str,
    pub system: bool,
    pub pos: Position<'a>,
    pub resolved: bool,
    pub created_at: DateTime<Utc>,
    pub internal: bool,
}

pub async fn add_note_imported(e: impl PgExecutor<'_>, n: ImportedNote<'_>) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO notes (merge_request_id, author_id, imported_author, parent_id, body, system, diff_id, base_sha, start_sha, head_sha,
                            old_path, new_path, old_line, new_line, resolved_at, created_at, updated_at, internal)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, CASE WHEN $15::boolean THEN $16::timestamptz END, $16, $16, $17) RETURNING id",
        n.merge_request_id,
        n.author_id,
        n.imported_author,
        n.parent_id,
        n.body,
        n.system,
        n.pos.diff_id,
        n.pos.base_sha,
        n.pos.start_sha,
        n.pos.head_sha,
        n.pos.old_path,
        n.pos.new_path,
        n.pos.old_line,
        n.pos.new_line,
        n.resolved,
        n.created_at,
        n.internal
    )
    .fetch_one(e)
    .await
}

/// Move a project's counter past imported numbers so new ones follow them.
pub async fn bump_iid(e: impl PgExecutor<'_>, project_id: i64, usage: &str, at_least: i64) -> Result<()> {
    sqlx::query!(
        "INSERT INTO internal_ids (project_id, usage, last_value) VALUES ($1, $2, $3)
         ON CONFLICT (project_id, usage) DO UPDATE SET last_value = greatest(internal_ids.last_value, EXCLUDED.last_value)",
        project_id,
        usage,
        at_least
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Filters for the GitLab-compatible list (`/api/v4`).
pub struct ListFilter<'a> {
    /// opened / closed / merged / all
    pub state: &'a str,
    pub source_branch: Option<&'a str>,
    pub target_branch: Option<&'a str>,
    pub author_id: Option<i64>,
    pub assignee_id: Option<i64>,
    pub reviewer_id: Option<i64>,
    pub updated_after: Option<DateTime<Utc>>,
    pub search: &'a str,
    /// created_at or updated_at
    pub order_by: &'a str,
    pub ascending: bool,
    pub limit: i64,
    pub offset: i64,
}

pub async fn list_filtered(e: impl PgExecutor<'_>, project_id: i64, f: ListFilter<'_>) -> Result<Vec<MergeRequest>> {
    sqlx::query_as!(
        MergeRequest,
        r#"SELECT m.id, m.project_id, m.iid, m.title, m.description, m.author_id, u.username AS "author_username?",
                  m.source_branch, m.target_branch, m.state, m.draft, m.squash, m.merge_commit_sha, m.merged_by,
                  m.merged_at, m.closed_at, m.created_at, m.updated_at, m.imported_author, m.stack_id, m.stack_base_sha,
                  m.auto_merge_by, m.auto_merge_method, m.auto_merge_sha, m.auto_merge_remove_source, m.auto_merge_target, m.remove_source_branch,
                  m.milestone_id, ms.title AS "milestone_title?"
           FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id LEFT JOIN milestones ms ON ms.id = m.milestone_id
           WHERE m.project_id = $1 AND ($2 = 'all' OR m.state = $2)
             AND ($3::text IS NULL OR m.source_branch = $3)
             AND ($4::text IS NULL OR m.target_branch = $4)
             AND ($5::bigint IS NULL OR m.author_id = $5)
             AND ($6::timestamptz IS NULL OR m.updated_at > $6)
             AND ($7 = '' OR strpos(lower(m.title), lower($7)) > 0 OR strpos(lower(m.description), lower($7)) > 0)
             AND ($12::bigint IS NULL OR EXISTS (SELECT 1 FROM merge_request_assignees a WHERE a.merge_request_id = m.id AND a.user_id = $12))
             AND ($13::bigint IS NULL OR EXISTS (SELECT 1 FROM merge_request_reviewers r WHERE r.merge_request_id = m.id AND r.user_id = $13))
           ORDER BY
             CASE WHEN $8 = 'created_at' AND $9 THEN m.created_at END ASC,
             CASE WHEN $8 = 'created_at' AND NOT $9 THEN m.created_at END DESC,
             CASE WHEN $8 <> 'created_at' AND $9 THEN m.updated_at END ASC,
             CASE WHEN $8 <> 'created_at' AND NOT $9 THEN m.updated_at END DESC,
             m.id DESC
           LIMIT $10 OFFSET $11"#,
        project_id,
        f.state,
        f.source_branch,
        f.target_branch,
        f.author_id,
        f.updated_after,
        f.search,
        f.order_by,
        f.ascending,
        f.limit,
        f.offset,
        f.assignee_id,
        f.reviewer_id
    )
    .fetch_all(e)
    .await
}

// ------------------------------------------------------------------ stacks (ADR-0019)

#[derive(Debug, Clone)]
pub struct Stack {
    pub id: i64,
    pub project_id: i64,
    pub trunk: String,
}

pub async fn create_stack(e: impl PgExecutor<'_>, project_id: i64, trunk: &str) -> Result<i64> {
    sqlx::query_scalar!("INSERT INTO merge_request_stacks (project_id, trunk) VALUES ($1, $2) RETURNING id", project_id, trunk)
        .fetch_one(e)
        .await
}

pub async fn find_stack(e: impl PgExecutor<'_>, id: i64) -> Result<Option<Stack>> {
    sqlx::query_as!(Stack, "SELECT id, project_id, trunk FROM merge_request_stacks WHERE id = $1", id).fetch_optional(e).await
}

pub async fn delete_stack(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM merge_request_stacks WHERE id = $1", id).execute(e).await?;
    Ok(())
}

/// Put an MR in a stack (None takes it out), with the base its own commits start after.
pub async fn set_stack(e: impl PgExecutor<'_>, mr_id: i64, stack_id: Option<i64>, base_sha: Option<&str>) -> Result<()> {
    sqlx::query!("UPDATE merge_requests SET stack_id = $2, stack_base_sha = $3 WHERE id = $1", mr_id, stack_id, base_sha)
        .execute(e)
        .await?;
    Ok(())
}

pub async fn set_stack_base(e: impl PgExecutor<'_>, mr_id: i64, base_sha: &str) -> Result<()> {
    sqlx::query!("UPDATE merge_requests SET stack_base_sha = $2 WHERE id = $1", mr_id, base_sha).execute(e).await?;
    Ok(())
}

pub async fn set_target(e: impl PgExecutor<'_>, mr_id: i64, target: &str) -> Result<()> {
    sqlx::query!("UPDATE merge_requests SET target_branch = $2, updated_at = now() WHERE id = $1", mr_id, target).execute(e).await?;
    Ok(())
}

/// Every MR of the given stacks (any state), oldest first.
pub async fn stack_members(e: impl PgExecutor<'_>, stack_ids: &[i64]) -> Result<Vec<MergeRequest>> {
    sqlx::query_as!(
        MergeRequest,
        r#"SELECT m.id, m.project_id, m.iid, m.title, m.description, m.author_id, u.username AS "author_username?",
                  m.source_branch, m.target_branch, m.state, m.draft, m.squash, m.merge_commit_sha, m.merged_by,
                  m.merged_at, m.closed_at, m.created_at, m.updated_at, m.imported_author, m.stack_id, m.stack_base_sha,
                  m.auto_merge_by, m.auto_merge_method, m.auto_merge_sha, m.auto_merge_remove_source, m.auto_merge_target, m.remove_source_branch,
                  m.milestone_id, ms.title AS "milestone_title?"
           FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id LEFT JOIN milestones ms ON ms.id = m.milestone_id
           WHERE m.stack_id = ANY($1) ORDER BY m.id"#,
        stack_ids
    )
    .fetch_all(e)
    .await
}

/// Open MRs targeting `branch` (MRs stacked on a branch, or merging into it).
pub async fn open_with_target(e: impl PgExecutor<'_>, project_id: i64, branch: &str) -> Result<Vec<MergeRequest>> {
    sqlx::query_as!(
        MergeRequest,
        r#"SELECT m.id, m.project_id, m.iid, m.title, m.description, m.author_id, u.username AS "author_username?",
                  m.source_branch, m.target_branch, m.state, m.draft, m.squash, m.merge_commit_sha, m.merged_by,
                  m.merged_at, m.closed_at, m.created_at, m.updated_at, m.imported_author, m.stack_id, m.stack_base_sha,
                  m.auto_merge_by, m.auto_merge_method, m.auto_merge_sha, m.auto_merge_remove_source, m.auto_merge_target, m.remove_source_branch,
                  m.milestone_id, ms.title AS "milestone_title?"
           FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id LEFT JOIN milestones ms ON ms.id = m.milestone_id
           WHERE m.project_id = $1 AND m.target_branch = $2 AND m.state = 'opened' ORDER BY m.id"#,
        project_id,
        branch
    )
    .fetch_all(e)
    .await
}

/// (iid, title, state) of a project's MRs among `iids`, for `!12` references.
pub async fn titles(e: impl PgExecutor<'_>, project_id: i64, iids: &[i64]) -> Result<Vec<(i64, String, String)>> {
    let rows = sqlx::query!("SELECT iid, title, state FROM merge_requests WHERE project_id = $1 AND iid = ANY($2)", project_id, iids)
        .fetch_all(e)
        .await?;
    Ok(rows.into_iter().map(|r| (r.iid, r.title, r.state)).collect())
}

/// A merge request that may name an issue, or close it: its description says.
pub struct Referencing {
    pub id: i64,
    pub iid: i64,
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub description: String,
    /// The branch it ends up on: its target, or its stack's trunk.
    pub lands_on: String,
    pub author_id: Option<i64>,
    pub author_username: Option<String>,
    pub author_name: Option<String>,
}

impl Referencing {
    /// Who wrote it, but for one written elsewhere (imported).
    pub fn author(&self) -> Option<UserBrief> {
        Some(UserBrief { id: self.author_id?, username: self.author_username.clone()?, name: self.author_name.clone().unwrap_or_default() })
    }
}

/// Merge requests whose title or description may reference issue `#iid` (the caller checks the Markdown), and those
/// listed by iid (`also`), the last updated or merged first.
pub async fn referencing_issue(e: impl PgExecutor<'_>, project_id: i64, iid: i64, also: &[i64]) -> Result<Vec<Referencing>> {
    sqlx::query_as!(
        Referencing,
        r#"SELECT m.id, m.iid, m.title, m.state, m.draft, m.description, COALESCE(s.trunk, m.target_branch) AS "lands_on!",
                  m.author_id, u.username AS "author_username?", u.name AS "author_name?"
           FROM merge_requests m LEFT JOIN merge_request_stacks s ON s.id = m.stack_id LEFT JOIN users u ON u.id = m.author_id
           WHERE m.project_id = $1
             AND (m.iid = ANY($3) OR (m.title || ' ' || m.description) ~ ('#' || $2::bigint::text || '([^[:digit:]]|$)'))
           ORDER BY coalesce(m.merged_at, m.updated_at) DESC, m.id DESC"#,
        project_id,
        iid,
        also
    )
    .fetch_all(e)
    .await
}

/// The open merge requests whose description may close an issue (the caller reads it), the last updated first;
/// with `merged`, those merged among these, the last merged first.
pub async fn closing_ones(e: impl PgExecutor<'_>, project_id: i64, merged: Option<&[i64]>) -> Result<Vec<Referencing>> {
    sqlx::query_as!(
        Referencing,
        r#"SELECT m.id, m.iid, m.title, m.state, m.draft, m.description, COALESCE(s.trunk, m.target_branch) AS "lands_on!",
                  m.author_id, u.username AS "author_username?", u.name AS "author_name?"
           FROM merge_requests m LEFT JOIN merge_request_stacks s ON s.id = m.stack_id LEFT JOIN users u ON u.id = m.author_id
           WHERE m.project_id = $1
             AND CASE WHEN $2::bigint[] IS NULL THEN m.state = 'opened' ELSE m.state = 'merged' AND m.iid = ANY($2) END
             AND m.description ~* '\m(clos|fix|resolv|implement)[a-z]*:?\s+#[0-9]'
           ORDER BY coalesce(m.merged_at, m.updated_at) DESC, m.id DESC"#,
        project_id,
        merged
    )
    .fetch_all(e)
    .await
}

/// Whether a pending auto-merge waits for the pipeline to succeed, required by the project or not.
pub async fn auto_merge_needs_pipeline(e: impl PgExecutor<'_>, mr_id: i64) -> Result<bool> {
    sqlx::query_scalar!("SELECT auto_merge_needs_pipeline FROM merge_requests WHERE id = $1", mr_id).fetch_one(e).await
}

/// Turn auto-merge on (with the reviewed head) or off (`by` None).
#[expect(clippy::too_many_arguments)]
pub async fn set_auto_merge(
    e: impl PgExecutor<'_>,
    mr_id: i64,
    by: Option<i64>,
    method: Option<&str>,
    sha: Option<&str>,
    remove_source: bool,
    target: Option<&str>,
    needs_pipeline: bool,
) -> Result<()> {
    sqlx::query!(
        "UPDATE merge_requests SET auto_merge_by = $2, auto_merge_method = $3, auto_merge_sha = $4, auto_merge_remove_source = $5,
                auto_merge_target = $6, auto_merge_needs_pipeline = $7
         WHERE id = $1",
        mr_id,
        by,
        method,
        sha,
        remove_source,
        target,
        needs_pipeline
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Open MRs waiting to auto-merge, (project_id, iid).
pub async fn auto_merge_pending(e: impl PgExecutor<'_>, limit: i64) -> Result<Vec<(i64, i64)>> {
    let rows = sqlx::query!(
        "SELECT project_id, iid FROM merge_requests WHERE auto_merge_by IS NOT NULL AND state = 'opened' ORDER BY updated_at LIMIT $1",
        limit
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.project_id, r.iid)).collect())
}

/// A stack retarget (not a person's edit) carries a pending auto-merge along.
pub async fn retarget_auto_merge(e: impl PgExecutor<'_>, mr_id: i64, target: &str) -> Result<()> {
    sqlx::query!("UPDATE merge_requests SET auto_merge_target = $2 WHERE id = $1 AND auto_merge_by IS NOT NULL", mr_id, target)
        .execute(e)
        .await?;
    Ok(())
}

/// The server rebased the branch (the layer below it in a stack merged): the same commits,
/// so a pending auto-merge set for `from` holds for `to`.
pub async fn follow_auto_merge(e: impl PgExecutor<'_>, mr_id: i64, from: &str, to: &str) -> Result<()> {
    sqlx::query!(
        "UPDATE merge_requests SET auto_merge_sha = $3 WHERE id = $1 AND auto_merge_by IS NOT NULL AND auto_merge_sha = $2",
        mr_id,
        from,
        to
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn set_suggestion_applied(e: impl PgExecutor<'_>, note_id: i64, sha: &str) -> Result<()> {
    sqlx::query!("UPDATE notes SET suggestion_applied_sha = $2 WHERE id = $1", note_id, sha).execute(e).await?;
    Ok(())
}

pub async fn set_remove_source_branch(e: impl PgExecutor<'_>, mr_id: i64, remove: bool) -> Result<()> {
    sqlx::query!("UPDATE merge_requests SET remove_source_branch = $2 WHERE id = $1", mr_id, remove).execute(e).await?;
    Ok(())
}

/// Comments written by people that everyone who sees the MR sees (not system
/// notes, not internal ones), per MR.
pub async fn user_notes_counts(e: impl PgExecutor<'_>, mr_ids: &[i64]) -> Result<Vec<(i64, i64)>> {
    Ok(sqlx::query!(
        r#"SELECT merge_request_id, count(*) AS "n!" FROM notes
           WHERE merge_request_id = ANY($1) AND NOT system AND NOT internal GROUP BY merge_request_id"#,
        mr_ids
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| (r.merge_request_id, r.n))
    .collect())
}

/// Open merge requests of a project (the sidebar's count).
/// Merge requests per state (opened, merged, closed) with `list`'s filters.
pub async fn count_by_state(e: impl PgExecutor<'_>, project_id: i64, search: &str, people: PeopleFilter<'_>) -> Result<(i64, i64, i64)> {
    let r = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE m.state = 'opened') AS "opened!",
                  count(*) FILTER (WHERE m.state = 'merged') AS "merged!",
                  count(*) FILTER (WHERE m.state = 'closed') AS "closed!"
           FROM merge_requests m
           WHERE m.project_id = $1
             AND ($2 = '' OR strpos(lower(m.title), lower($2)) > 0 OR strpos(lower(m.source_branch), lower($2)) > 0
                  OR m.iid::text = $2 OR ('!' || m.iid::text) = $2)
             AND ($3::bigint IS NULL OR m.author_id = $3)
             AND ($4::bigint IS NULL OR EXISTS (SELECT 1 FROM merge_request_assignees a WHERE a.merge_request_id = m.id AND a.user_id = $4))
             AND ($5::bigint IS NULL OR EXISTS (SELECT 1 FROM merge_request_reviewers r WHERE r.merge_request_id = m.id AND r.user_id = $5))
             AND ($6::bigint IS NULL OR ($6 = 0 AND m.milestone_id IS NULL) OR m.milestone_id = $6)
             AND ($7::text IS NULL OR EXISTS (SELECT 1 FROM merge_request_labels ml JOIN labels l ON l.id = ml.label_id
                                              WHERE ml.merge_request_id = m.id AND l.name = $7))"#,
        project_id,
        search,
        people.author_id,
        people.assignee_id,
        people.reviewer_id,
        people.milestone_id,
        people.label
    )
    .fetch_one(e)
    .await?;
    Ok((r.opened, r.merged, r.closed))
}

/// A merge request, by the branch it comes from.
#[derive(Debug, Clone)]
pub struct OfBranch {
    pub source_branch: String,
    pub target_branch: String,
    pub iid: i64,
    pub title: String,
    pub draft: bool,
    pub merge_commit_sha: Option<String>,
}

/// The open merge request (the newest) from each of these branches.
pub async fn open_per_source_branch(e: impl PgExecutor<'_>, project_id: i64, branches: &[String]) -> Result<Vec<OfBranch>> {
    sqlx::query_as!(
        OfBranch,
        "SELECT DISTINCT ON (source_branch) source_branch, target_branch, iid, title, draft, merge_commit_sha FROM merge_requests
          WHERE project_id = $1 AND state = 'opened' AND source_branch = ANY($2) ORDER BY source_branch, iid DESC",
        project_id,
        branches
    )
    .fetch_all(e)
    .await
}

/// The merge requests that merged each of these branches as it is now, at its commit in `commits` (at the same place),
/// the newest first. What landed is the last version from before the merge (a push during it may have made another; an
/// import has one alone, whenever that was), or the merge's own commit, where a rebase left the branch.
pub async fn merged_at(e: impl PgExecutor<'_>, project_id: i64, branches: &[String], commits: &[String]) -> Result<Vec<OfBranch>> {
    sqlx::query_as!(
        OfBranch,
        r#"SELECT m.source_branch, m.target_branch, m.iid, m.title, m.draft, m.merge_commit_sha
             FROM unnest($2::text[], $3::text[]) AS b(name, commit)
             JOIN merge_requests m ON m.project_id = $1 AND m.state = 'merged' AND m.source_branch = b.name
             LEFT JOIN LATERAL (SELECT head_sha FROM merge_request_diffs WHERE merge_request_id = m.id
                                 ORDER BY created_at <= m.merged_at DESC, version DESC LIMIT 1) d ON true
            WHERE b.commit IN (d.head_sha, m.merge_commit_sha)
            ORDER BY m.iid DESC"#,
        project_id,
        branches,
        commits
    )
    .fetch_all(e)
    .await
}

/// What a project's branches are used for.
#[derive(Debug, Default)]
pub struct BranchUses {
    /// Those merge requests go into, or went into.
    pub bases: HashSet<String>,
    /// Those an open merge request comes from, and its author.
    pub open: HashMap<String, Option<i64>>,
    /// Those a schedule runs, or will once resumed.
    pub scheduled: HashSet<String>,
}

pub async fn branch_uses(e: impl PgExecutor<'_>, project_id: i64) -> Result<BranchUses> {
    let rows = sqlx::query!(
        r#"SELECT DISTINCT target_branch AS "name!", 'base' AS "used!", NULL::bigint AS author_id
             FROM merge_requests WHERE project_id = $1 AND state IN ('opened', 'merged')
           UNION ALL SELECT source_branch, 'open', author_id FROM merge_requests WHERE project_id = $1 AND state = 'opened'
           UNION ALL SELECT ref, 'schedule', NULL FROM ci_pipeline_schedules WHERE project_id = $1"#,
        project_id
    )
    .fetch_all(e)
    .await?;
    let mut uses = BranchUses::default();
    for r in rows {
        match r.used.as_str() {
            "base" => {
                uses.bases.insert(r.name);
            }
            "open" => {
                uses.open.insert(r.name, r.author_id);
            }
            _ => {
                uses.scheduled.insert(r.name);
            }
        }
    }
    Ok(uses)
}

// ------------------------------------------------------------------ links

/// A merge request as a link names it: `!12 Fix the login`, with its state.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct MrRef {
    pub iid: i64,
    pub title: String,
    /// opened, merged, closed or locked
    pub state: String,
}

/// The merge request a pipeline (or a deployment) is for: its own (a merge
/// request pipeline), else the open one from its branch, else the one whose
/// merge made its commit.
pub async fn of_pipeline(
    e: impl PgExecutor<'_>,
    project_id: i64,
    merge_request_id: Option<i64>,
    git_ref: &str,
    tag: bool,
    sha: &str,
) -> Result<Option<MrRef>> {
    sqlx::query_as!(
        MrRef,
        "SELECT m.iid, m.title, m.state FROM merge_requests m
          WHERE m.project_id = $1
            AND (m.id = $2 OR (NOT $3 AND m.state = 'opened' AND m.source_branch = $4) OR (m.state = 'merged' AND m.merge_commit_sha = $5))
          ORDER BY (m.id = $2) IS TRUE DESC, m.state = 'opened' DESC, m.id DESC LIMIT 1",
        project_id,
        merge_request_id,
        tag,
        git_ref,
        sha
    )
    .fetch_optional(e)
    .await
}

// ------------------------------------------------------------------ the commits page

/// A merged merge request, as the history of a branch tells the commits it put there.
#[derive(Debug, Clone)]
pub struct Merged {
    pub iid: i64,
    pub title: String,
    pub author_username: Option<String>,
    /// Their name here, else on the forge it was imported from.
    pub author_name: Option<String>,
    pub source_branch: String,
    pub target_branch: String,
    pub merge_commit_sha: String,
    pub merged_at: Option<DateTime<Utc>>,
    /// Its last version, whose commits a rebase wrote again.
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub commits_count: i32,
}

/// The merge requests merged as one of these commits.
pub async fn merged_as(e: impl PgExecutor<'_>, project_id: i64, commits: &[String]) -> Result<Vec<Merged>> {
    sqlx::query_as!(
        Merged,
        r#"SELECT m.iid, m.title, u.username AS "author_username?",
                  coalesce(nullif(u.name, ''), u.username, m.imported_author) AS author_name,
                  m.source_branch, m.target_branch, m.merge_commit_sha AS "merge_commit_sha!", m.merged_at,
                  d.base_sha AS "base_sha?", d.head_sha AS "head_sha?", coalesce(d.commits_count, 0) AS "commits_count!"
             FROM merge_requests m
             LEFT JOIN users u ON u.id = m.author_id
             LEFT JOIN LATERAL (SELECT base_sha, head_sha, commits_count FROM merge_request_diffs
                                 WHERE merge_request_id = m.id ORDER BY version DESC LIMIT 1) d ON true
            WHERE m.project_id = $1 AND m.state = 'merged' AND m.merge_commit_sha = ANY($2)
            ORDER BY m.iid"#,
        project_id,
        commits
    )
    .fetch_all(e)
    .await
}

/// Who opened each of these, by name: their own here, else the one they had where it was imported from.
pub async fn author_names(e: impl PgExecutor<'_>, mr_ids: &[i64]) -> Result<Vec<(i64, String)>> {
    let rows = sqlx::query!(
        r#"SELECT m.id AS "id!", coalesce(nullif(u.name, ''), u.username, m.imported_author) AS name
             FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id WHERE m.id = ANY($1)"#,
        mr_ids
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().filter_map(|r| Some((r.id, r.name?))).collect())
}

/// The open merge requests into these branches, the ones updated last first.
pub async fn open_into(e: impl PgExecutor<'_>, project_id: i64, branches: &[String], limit: i64) -> Result<Vec<MergeRequest>> {
    sqlx::query_as!(
        MergeRequest,
        r#"SELECT m.id, m.project_id, m.iid, m.title, m.description, m.author_id, u.username AS "author_username?",
                  m.source_branch, m.target_branch, m.state, m.draft, m.squash, m.merge_commit_sha, m.merged_by,
                  m.merged_at, m.closed_at, m.created_at, m.updated_at, m.imported_author, m.stack_id, m.stack_base_sha,
                  m.auto_merge_by, m.auto_merge_method, m.auto_merge_sha, m.auto_merge_remove_source, m.auto_merge_target, m.remove_source_branch,
                  m.milestone_id, ms.title AS "milestone_title?"
           FROM merge_requests m LEFT JOIN users u ON u.id = m.author_id LEFT JOIN milestones ms ON ms.id = m.milestone_id
           WHERE m.project_id = $1 AND m.target_branch = ANY($2) AND m.state = 'opened'
           ORDER BY m.updated_at DESC, m.id DESC LIMIT $3"#,
        project_id,
        branches,
        limit
    )
    .fetch_all(e)
    .await
}

/// An open merge request, by the two ends of its latest version.
#[derive(Debug, Clone)]
pub struct OpenTip {
    pub iid: i64,
    pub source_branch: String,
    pub base_sha: String,
    pub head_sha: String,
}

/// The open merge requests into a branch, the ones updated last first, without what they say.
pub async fn open_tips(e: impl PgExecutor<'_>, project_id: i64, branch: &str, limit: i64) -> Result<Vec<OpenTip>> {
    sqlx::query_as!(
        OpenTip,
        r#"SELECT m.iid, m.source_branch, d.base_sha, d.head_sha
             FROM merge_requests m
            CROSS JOIN LATERAL (SELECT base_sha, head_sha FROM merge_request_diffs
                                 WHERE merge_request_id = m.id ORDER BY version DESC LIMIT 1) d
            WHERE m.project_id = $1 AND m.target_branch = $2 AND m.state = 'opened'
            ORDER BY m.updated_at DESC, m.id DESC LIMIT $3"#,
        project_id,
        branch,
        limit
    )
    .fetch_all(e)
    .await
}

/// How many are open into this branch.
pub async fn count_open_into(e: impl PgExecutor<'_>, project_id: i64, branch: &str) -> Result<i64> {
    let n = sqlx::query_scalar!(
        "SELECT count(*) FROM merge_requests WHERE project_id = $1 AND target_branch = $2 AND state = 'opened'",
        project_id,
        branch
    );
    Ok(n.fetch_one(e).await?.unwrap_or(0))
}

/// The merge requests of these branches, open or not: (branch, open, the commit its last version ends at).
pub async fn from_branches(e: impl PgExecutor<'_>, project_id: i64, branches: &[String]) -> Result<Vec<(String, bool, Option<String>)>> {
    let rows = sqlx::query!(
        r#"SELECT m.source_branch, m.state = 'opened' AS "open!", d.head_sha AS "head_sha?"
             FROM merge_requests m
             LEFT JOIN LATERAL (SELECT head_sha FROM merge_request_diffs
                                 WHERE merge_request_id = m.id ORDER BY version DESC LIMIT 1) d ON true
            WHERE m.project_id = $1 AND m.source_branch = ANY($2)"#,
        project_id,
        branches
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.source_branch, r.open, r.head_sha)).collect())
}
