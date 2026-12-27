//! The Forgust bot (ADR-0026): which projects turned it on or off (on when
//! they never chose), the groups'
//! defaults, and the merge requests it holds.

use sqlx::PgExecutor;

use crate::Result;

/// The project's choice (None: it never chose, and the bot is on).
pub async fn enabled(e: impl PgExecutor<'_>, project_id: i64) -> Result<Option<bool>> {
    sqlx::query_scalar!("SELECT enabled FROM bot_settings WHERE project_id = $1", project_id).fetch_optional(e).await
}

pub async fn set_enabled(e: impl PgExecutor<'_>, project_id: i64, enabled: bool, user_id: Option<i64>) -> Result<()> {
    sqlx::query!(
        "INSERT INTO bot_settings (project_id, enabled, user_id) VALUES ($1, $2, $3)
         ON CONFLICT (project_id) DO UPDATE SET enabled = $2, user_id = $3, updated_at = now()",
        project_id,
        enabled,
        user_id
    )
    .execute(e)
    .await?;
    Ok(())
}

// ------------------------------------------------------------ group defaults

pub async fn group_default(e: impl PgExecutor<'_>, namespace_id: i64) -> Result<bool> {
    Ok(sqlx::query_scalar!("SELECT enabled FROM bot_group_defaults WHERE namespace_id = $1", namespace_id)
        .fetch_optional(e)
        .await?
        .unwrap_or(false))
}

pub async fn set_group_default(e: impl PgExecutor<'_>, namespace_id: i64, enabled: bool) -> Result<()> {
    sqlx::query!(
        "INSERT INTO bot_group_defaults (namespace_id, enabled) VALUES ($1, $2)
         ON CONFLICT (namespace_id) DO UPDATE SET enabled = $2, updated_at = now()",
        namespace_id,
        enabled
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Whether a group above `traversal_ids` (the project's namespace path) turned
/// the bot on for its projects.
pub async fn inherited_default(e: impl PgExecutor<'_>, traversal_ids: &[i64]) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM bot_group_defaults WHERE enabled AND namespace_id = ANY ($1)) AS "x!""#,
        traversal_ids
    )
    .fetch_one(e)
    .await
}

/// Projects under a group that never chose (no settings yet).
pub async fn undecided_projects_under(e: impl PgExecutor<'_>, namespace_id: i64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT p.id FROM projects p JOIN namespaces n ON n.id = p.namespace_id
          WHERE $1 = ANY (n.traversal_ids) AND NOT EXISTS (SELECT 1 FROM bot_settings s WHERE s.project_id = p.id)
          ORDER BY p.id",
        namespace_id
    )
    .fetch_all(e)
    .await
}

// --------------------------------------------------------------------- holds

/// Who put the merge request on hold (their username), when it is; a hold
/// whose author is gone reads `Some(None)`.
pub async fn held_by(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<Option<Option<String>>> {
    sqlx::query_scalar!(
        r#"SELECT u.username AS "username?" FROM merge_request_holds h LEFT JOIN users u ON u.id = h.user_id
            WHERE h.merge_request_id = $1"#,
        merge_request_id
    )
    .fetch_optional(e)
    .await
}

/// Put on hold; false when it already was.
pub async fn hold(e: impl PgExecutor<'_>, merge_request_id: i64, user_id: i64) -> Result<bool> {
    let n = sqlx::query!(
        "INSERT INTO merge_request_holds (merge_request_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        merge_request_id,
        user_id
    )
    .execute(e)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Lift every hold of a project's merge requests (the bot is turned off: no
/// `/unhold` would be read): their ids and iids.
pub async fn unhold_project(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<(i64, i64)>> {
    let rows = sqlx::query!(
        "DELETE FROM merge_request_holds h USING merge_requests m
         WHERE m.id = h.merge_request_id AND m.project_id = $1
         RETURNING m.id, m.iid",
        project_id
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.id, r.iid)).collect())
}

/// Lift the hold; false when there was none.
pub async fn unhold(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<bool> {
    let n = sqlx::query!("DELETE FROM merge_request_holds WHERE merge_request_id = $1", merge_request_id).execute(e).await?.rows_affected();
    Ok(n > 0)
}

// --------------------------------------------------------------- auto-labels

/// The labels the bot's rules asked for when it last looked at the merge
/// request, and whether the bot put each on (else it was there already).
pub async fn auto_labels(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<Vec<(String, bool)>> {
    let rows =
        sqlx::query!("SELECT name, added FROM merge_request_auto_labels WHERE merge_request_id = $1 ORDER BY name", merge_request_id)
            .fetch_all(e)
            .await?;
    Ok(rows.into_iter().map(|r| (r.name, r.added)).collect())
}

/// What the rules ask for now ([`auto_labels`]): the rest is forgotten.
pub async fn set_auto_labels(conn: &mut sqlx::PgConnection, merge_request_id: i64, labels: &[(String, bool)]) -> Result<()> {
    let (names, added): (Vec<String>, Vec<bool>) = labels.iter().cloned().unzip();
    sqlx::query!("DELETE FROM merge_request_auto_labels WHERE merge_request_id = $1 AND name <> ALL ($2)", merge_request_id, &names)
        .execute(&mut *conn)
        .await?;
    sqlx::query!(
        "INSERT INTO merge_request_auto_labels (merge_request_id, name, added)
         SELECT $1, n, a FROM unnest($2::text[], $3::bool[]) AS l (n, a)
         ON CONFLICT (merge_request_id, name) DO UPDATE SET added = excluded.added",
        merge_request_id,
        &names,
        &added
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

// ----------------------------------------------------------------- reviewers

/// Forget [`claim_review`]: asking failed, the next change asks again.
pub async fn release_review(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM merge_request_bot_reviews WHERE merge_request_id = $1", merge_request_id).execute(e).await?;
    Ok(())
}

/// Mark the merge request as looked at for reviewers; false when it already was.
pub async fn claim_review(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<bool> {
    let n = sqlx::query!("INSERT INTO merge_request_bot_reviews (merge_request_id) VALUES ($1) ON CONFLICT DO NOTHING", merge_request_id)
        .execute(e)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// When the bot last chose each of `user_ids` in the project (those never chosen are left out).
pub async fn review_turns(e: impl PgExecutor<'_>, project_id: i64, user_ids: &[i64]) -> Result<Vec<(i64, chrono::DateTime<chrono::Utc>)>> {
    Ok(sqlx::query!("SELECT user_id, picked_at FROM bot_review_turns WHERE project_id = $1 AND user_id = ANY ($2)", project_id, user_ids)
        .fetch_all(e)
        .await?
        .into_iter()
        .map(|r| (r.user_id, r.picked_at))
        .collect())
}

pub async fn took_review_turn(e: impl PgExecutor<'_>, project_id: i64, user_ids: &[i64]) -> Result<()> {
    sqlx::query!(
        "INSERT INTO bot_review_turns (project_id, user_id, picked_at) SELECT $1, u, clock_timestamp() FROM unnest($2::bigint[]) AS u
         ON CONFLICT (project_id, user_id) DO UPDATE SET picked_at = clock_timestamp()",
        project_id,
        user_ids
    )
    .execute(e)
    .await?;
    Ok(())
}

/// How many open merge requests of the project each of `user_ids` is asked to
/// review (those with none are left out).
pub async fn review_loads(e: impl PgExecutor<'_>, project_id: i64, user_ids: &[i64]) -> Result<Vec<(i64, i64)>> {
    Ok(sqlx::query!(
        r#"SELECT r.user_id, count(*) AS "n!" FROM merge_request_reviewers r JOIN merge_requests m ON m.id = r.merge_request_id
            WHERE m.project_id = $1 AND m.state = 'opened' AND r.user_id = ANY ($2) GROUP BY r.user_id"#,
        project_id,
        user_ids
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| (r.user_id, r.n))
    .collect())
}

// ----------------------------------------------------------------- backports

/// A backport to do once its merge request is merged.
#[derive(Debug)]
pub struct WaitingBackport {
    pub id: i64,
    pub branch: String,
    pub user_id: Option<i64>,
    /// Asked with an administrator's powers.
    pub as_admin: bool,
    /// Asked by the label alone.
    pub by_label: bool,
    /// What its branch was made at, when an earlier run got that far.
    pub head_sha: Option<String>,
    /// What follows a push was queued for it.
    pub pushed: bool,
}

/// Ask for the backport of a merge request to `branch`; false when it waits already. The last to
/// ask takes over one that waits, until its branch is pushed: a command from a label too (it no
/// longer goes with it), a label not from a command.
pub async fn ask_backport(
    e: impl PgExecutor<'_>,
    merge_request_id: i64,
    branch: &str,
    (user_id, as_admin): (i64, bool),
    by_label: bool,
) -> Result<bool> {
    let n = sqlx::query!(
        "INSERT INTO merge_request_backports AS b (merge_request_id, branch, user_id, by_label, as_admin) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (merge_request_id, branch) DO UPDATE
            SET state = 'waiting', user_id = excluded.user_id, by_label = excluded.by_label, as_admin = excluded.as_admin,
                opened_id = NULL, pushed = b.pushed AND b.state <> 'opened'
          WHERE b.state <> 'waiting'
             OR (NOT b.pushed AND (b.by_label OR NOT excluded.by_label)
                 AND (b.by_label <> excluded.by_label OR b.user_id IS DISTINCT FROM excluded.user_id
                      OR (excluded.as_admin AND NOT b.as_admin)))",
        merge_request_id,
        branch,
        user_id,
        by_label,
        as_admin
    )
    .execute(e)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// The merge request that already backports this one to `branch`: its number, state and source branch.
pub async fn backport_opened(e: impl PgExecutor<'_>, merge_request_id: i64, branch: &str) -> Result<Option<(i64, String, String)>> {
    Ok(sqlx::query!(
        "SELECT m.iid, m.state, m.source_branch FROM merge_request_backports b JOIN merge_requests m ON m.id = b.opened_id
          WHERE b.merge_request_id = $1 AND b.branch = $2 AND b.state = 'opened'",
        merge_request_id,
        branch
    )
    .fetch_optional(e)
    .await?
    .map(|r| (r.iid, r.state, r.source_branch)))
}

/// The commits that brought to other branches what these brought: those the backports of the merge requests
/// merged as one of them were merged as.
pub async fn backported_as(e: impl PgExecutor<'_>, project_id: i64, commits: &[String]) -> Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"SELECT b.merge_commit_sha AS "sha!" FROM merge_requests m
             JOIN merge_request_backports k ON k.merge_request_id = m.id
             JOIN merge_requests b ON b.id = k.opened_id
            WHERE m.project_id = $1 AND m.state = 'merged' AND m.merge_commit_sha = ANY($2) AND b.merge_commit_sha IS NOT NULL
            ORDER BY b.id"#,
        project_id,
        commits
    )
    .fetch_all(e)
    .await
}

pub async fn waiting_backports(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<Vec<WaitingBackport>> {
    sqlx::query_as!(
        WaitingBackport,
        "SELECT id, branch, user_id, as_admin, by_label, head_sha, pushed FROM merge_request_backports
          WHERE merge_request_id = $1 AND state = 'waiting' ORDER BY id",
        merge_request_id
    )
    .fetch_all(e)
    .await
}

/// Its branch is about to be made at `sha`.
pub async fn backport_head(e: impl PgExecutor<'_>, id: i64, sha: &str) -> Result<()> {
    sqlx::query!("UPDATE merge_request_backports SET head_sha = $2, pushed = false WHERE id = $1", id, sha).execute(e).await?;
    Ok(())
}

/// Its branch is pushed with this transaction: from then on nobody cancels it or takes it over.
/// False when somebody did since `w` was read.
pub async fn backport_pushed(e: impl PgExecutor<'_>, w: &WaitingBackport) -> Result<bool> {
    let n = sqlx::query!(
        "UPDATE merge_request_backports SET pushed = true
          WHERE id = $1 AND state = 'waiting' AND user_id IS NOT DISTINCT FROM $2 AND by_label = $3 AND as_admin = $4",
        w.id,
        w.user_id,
        w.by_label,
        w.as_admin
    )
    .execute(e)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Done: it opened this merge request.
pub async fn backport_done(e: impl PgExecutor<'_>, id: i64, opened_id: i64) -> Result<()> {
    sqlx::query!("UPDATE merge_request_backports SET opened_id = $2, state = 'opened' WHERE id = $1", id, opened_id).execute(e).await?;
    Ok(())
}

/// It failed. False when it was canceled or taken over since `w` was read: it is no longer that one's.
pub async fn backport_failed(e: impl PgExecutor<'_>, w: &WaitingBackport) -> Result<bool> {
    let n = sqlx::query!(
        "UPDATE merge_request_backports SET state = 'failed'
          WHERE id = $1 AND state = 'waiting' AND user_id IS NOT DISTINCT FROM $2 AND by_label = $3 AND as_admin = $4",
        w.id,
        w.user_id,
        w.by_label,
        w.as_admin
    )
    .execute(e)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// The labels that asked for them went: those of `branches` that waited for no other reason, forgotten.
pub async fn cancel_label_backports(e: impl PgExecutor<'_>, merge_request_id: i64, branches: &[String]) -> Result<Vec<String>> {
    sqlx::query_scalar!(
        "DELETE FROM merge_request_backports WHERE merge_request_id = $1 AND branch = ANY ($2) AND by_label
            AND state = 'waiting' AND NOT pushed
         RETURNING branch",
        merge_request_id,
        branches
    )
    .fetch_all(e)
    .await
}

/// The bot is turned off: what waited is forgotten.
pub async fn cancel_project_backports(e: impl PgExecutor<'_>, project_id: i64) -> Result<()> {
    sqlx::query!(
        "DELETE FROM merge_request_backports b USING merge_requests m
          WHERE m.id = b.merge_request_id AND m.project_id = $1 AND b.state = 'waiting' AND NOT b.pushed",
        project_id
    )
    .execute(e)
    .await?;
    Ok(())
}
