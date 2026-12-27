//! The Smart View: the instance's settings, per-project settings, and the maps
//! kept: the latest of the default branch and of each open merge request.

use sqlx::PgExecutor;

use crate::Result;

#[derive(Debug, Clone)]
pub struct Settings {
    pub project_id: i64,
    pub enabled: bool,
    pub user_id: Option<i64>,
}

pub async fn get(e: impl PgExecutor<'_>, project_id: i64) -> Result<Option<Settings>> {
    sqlx::query_as!(Settings, "SELECT project_id, enabled, user_id FROM smart_view_settings WHERE project_id = $1", project_id)
        .fetch_optional(e)
        .await
}

/// Turn it on or off; `user_id`, who did, is kept when None.
pub async fn set(e: impl PgExecutor<'_>, project_id: i64, enabled: bool, user_id: Option<i64>) -> Result<()> {
    sqlx::query!(
        "INSERT INTO smart_view_settings (project_id, enabled, user_id) VALUES ($1, $2, $3)
         ON CONFLICT (project_id) DO UPDATE SET enabled = $2,
             user_id = coalesce($3, smart_view_settings.user_id), updated_at = now()",
        project_id,
        enabled,
        user_id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Projects with the Smart View on.
pub async fn enabled_count(e: impl PgExecutor<'_>) -> Result<i64> {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM smart_view_settings WHERE enabled"#).fetch_one(e).await
}

// ------------------------------------------------------------ instance

/// The administrator's changes over the config file: the fields set.
pub async fn instance(e: impl PgExecutor<'_>) -> Result<serde_json::Value> {
    Ok(sqlx::query_scalar!("SELECT overrides FROM smart_view_instance WHERE id").fetch_optional(e).await?.unwrap_or(serde_json::json!({})))
}

pub async fn set_instance(e: impl PgExecutor<'_>, overrides: &serde_json::Value) -> Result<()> {
    sqlx::query!(
        "INSERT INTO smart_view_instance (id, overrides) VALUES (true, $1)
         ON CONFLICT (id) DO UPDATE SET overrides = $1, updated_at = now()",
        overrides
    )
    .execute(e)
    .await?;
    Ok(())
}

// ------------------------------------------------------------ maps

/// A commit mapped or being mapped, without its report.
#[derive(Debug, Clone)]
pub struct Map {
    pub id: i64,
    pub project_id: i64,
    /// None: the default branch's.
    pub merge_request_id: Option<i64>,
    pub git_ref: String,
    pub sha: String,
    /// pending, ready or failed
    pub state: String,
    pub error: Option<String>,
    /// When the commit was taken to map: pipelines of later commits are not its own.
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// The engine that made it, once it is ready.
    pub engine: i32,
}

/// Take `sha` to map for the default branch (`merge_request_id` None) or a
/// merge request: its id, or None when it is mapped or being mapped already.
/// A try that failed is forgotten: it is tried again.
pub async fn claim(
    tx: &mut sqlx::PgConnection,
    project_id: i64,
    merge_request_id: Option<i64>,
    git_ref: &str,
    sha: &str,
) -> Result<Option<i64>> {
    sqlx::query!(
        "DELETE FROM smart_view_maps
          WHERE project_id = $1 AND coalesce(merge_request_id, 0) = coalesce($2::bigint, 0) AND sha = $3 AND state = 'failed'",
        project_id,
        merge_request_id,
        sha
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query_scalar!(
        "INSERT INTO smart_view_maps (project_id, merge_request_id, git_ref, sha) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id, coalesce(merge_request_id, 0), sha) DO NOTHING RETURNING id",
        project_id,
        merge_request_id,
        git_ref,
        sha
    )
    .fetch_optional(&mut *tx)
    .await
}

/// `sha` is the head of the branch or merge request: the maps of its other commits still to make
/// are given up (their jobs find them gone).
pub async fn drop_pending_but(e: impl PgExecutor<'_>, project_id: i64, merge_request_id: Option<i64>, sha: &str) -> Result<()> {
    sqlx::query!(
        "DELETE FROM smart_view_maps
          WHERE project_id = $1 AND coalesce(merge_request_id, 0) = coalesce($2::bigint, 0) AND state = 'pending' AND sha <> $3",
        project_id,
        merge_request_id,
        sha
    )
    .execute(e)
    .await?;
    Ok(())
}

/// A commit taken to map, its job begun (again, when it is retried), by `engine`; or one mapped by
/// an older engine, to map again. None when it went since, or is mapped already.
pub async fn start(e: impl PgExecutor<'_>, id: i64, engine: i32) -> Result<Option<Map>> {
    sqlx::query_as!(
        Map,
        "UPDATE smart_view_maps SET started_at = now(), tried = $2
          WHERE id = $1 AND (state = 'pending' OR (state = 'ready' AND engine < $2))
          RETURNING id, project_id, merge_request_id, git_ref, sha, state, error, created_at, engine",
        id,
        engine
    )
    .fetch_optional(e)
    .await
}

/// Maps an older engine than `engine` made, to make again, once each: the default branches' first
/// (the merge requests' are compared with them), `limit` at most.
pub async fn outdated(e: impl PgExecutor<'_>, engine: i32, limit: i64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM smart_view_maps WHERE state = 'ready' AND tried < $1 ORDER BY merge_request_id IS NOT NULL, id LIMIT $2",
        engine,
        limit
    )
    .fetch_all(e)
    .await
}

/// Open merge requests no map was asked for, of the projects with the Smart View on (of `project`
/// alone when told): those opened before it was, or reopened; and the head of each one's latest
/// version. The ones that moved last first, so many that `at_once` commits at most wait for a map.
pub async fn unmapped(e: impl PgExecutor<'_>, project: Option<i64>, at_once: i64) -> Result<Vec<(i64, String)>> {
    let rows = sqlx::query!(
        "SELECT mr.id, d.head_sha
           FROM smart_view_settings s
           JOIN projects p ON p.id = s.project_id AND p.archived_at IS NULL
           JOIN merge_requests mr ON mr.project_id = p.id AND mr.state = 'opened'
           JOIN LATERAL (SELECT head_sha FROM merge_request_diffs WHERE merge_request_id = mr.id ORDER BY version DESC LIMIT 1) d ON true
          WHERE s.enabled AND ($1::bigint IS NULL OR s.project_id = $1)
            AND NOT EXISTS (SELECT 1 FROM smart_view_maps m WHERE m.merge_request_id = mr.id)
          ORDER BY mr.updated_at DESC, mr.id DESC
          LIMIT greatest($2 - (SELECT count(*) FROM smart_view_maps WHERE state = 'pending'), 0)",
        project,
        at_once
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.id, r.head_sha)).collect())
}

/// The commit was mapped, or mapped again by a newer engine: the map is ready, and the older ones
/// of the same branch or merge request go (one newer, still being mapped, stays). False, and
/// nothing done, when the commit is no longer wanted (given up, the Smart View turned off).
pub async fn ready(tx: &mut sqlx::PgConnection, id: i64, report: &serde_json::Value, engine: i32) -> Result<bool> {
    let row = sqlx::query!(
        "UPDATE smart_view_maps SET state = 'ready', report = $2, error = NULL, finished_at = now(), engine = $3
          WHERE id = $1 AND (state = 'pending' OR (state = 'ready' AND engine < $3)) RETURNING project_id, merge_request_id",
        id,
        report,
        engine
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else { return Ok(false) };
    sqlx::query!(
        "DELETE FROM smart_view_maps
          WHERE project_id = $1 AND coalesce(merge_request_id, 0) = coalesce($2::bigint, 0) AND id < $3",
        row.project_id,
        row.merge_request_id,
        id
    )
    .execute(&mut *tx)
    .await?;
    Ok(true)
}

/// The commit could not be mapped. The last map that is ready stays shown; an
/// older failure goes. Nothing when it was settled already.
pub async fn fail(tx: &mut sqlx::PgConnection, id: i64, error: &str) -> Result<()> {
    let row = sqlx::query!(
        "UPDATE smart_view_maps SET state = 'failed', error = $2, finished_at = now()
          WHERE id = $1 AND state = 'pending' RETURNING project_id, merge_request_id",
        id,
        error
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else { return Ok(()) };
    sqlx::query!(
        "DELETE FROM smart_view_maps
          WHERE project_id = $1 AND coalesce(merge_request_id, 0) = coalesce($2::bigint, 0) AND id < $3 AND state = 'failed'",
        row.project_id,
        row.merge_request_id,
        id
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// The latest map that is ready of the default branch (`merge_request_id`
/// None) or of a merge request.
pub async fn latest_ready(e: impl PgExecutor<'_>, project_id: i64, merge_request_id: Option<i64>) -> Result<Option<Map>> {
    sqlx::query_as!(
        Map,
        "SELECT id, project_id, merge_request_id, git_ref, sha, state, error, created_at, engine FROM smart_view_maps
          WHERE project_id = $1 AND coalesce(merge_request_id, 0) = coalesce($2::bigint, 0) AND state = 'ready'
          ORDER BY id DESC LIMIT 1",
        project_id,
        merge_request_id
    )
    .fetch_optional(e)
    .await
}

/// The latest map that is ready of the default branch, and of each of these merge requests.
pub async fn latest_ready_of(e: impl PgExecutor<'_>, project_id: i64, merge_request_ids: &[i64]) -> Result<Vec<Map>> {
    sqlx::query_as!(
        Map,
        "SELECT DISTINCT ON (merge_request_id) id, project_id, merge_request_id, git_ref, sha, state, error, created_at, engine FROM smart_view_maps
          WHERE project_id = $1 AND state = 'ready' AND (merge_request_id IS NULL OR merge_request_id = ANY($2))
          ORDER BY merge_request_id, id DESC",
        project_id,
        merge_request_ids
    )
    .fetch_all(e)
    .await
}

/// A ready map's report, as assay wrote it. None when the map went since.
pub async fn report(e: impl PgExecutor<'_>, id: i64) -> Result<Option<serde_json::Value>> {
    Ok(sqlx::query_scalar!("SELECT report FROM smart_view_maps WHERE id = $1", id).fetch_optional(e).await?.flatten())
}

/// The latest commit taken to map, whatever came of it.
pub async fn latest(e: impl PgExecutor<'_>, project_id: i64, merge_request_id: Option<i64>) -> Result<Option<Map>> {
    sqlx::query_as!(
        Map,
        "SELECT id, project_id, merge_request_id, git_ref, sha, state, error, created_at, engine FROM smart_view_maps
          WHERE project_id = $1 AND coalesce(merge_request_id, 0) = coalesce($2::bigint, 0)
          ORDER BY id DESC LIMIT 1",
        project_id,
        merge_request_id
    )
    .fetch_optional(e)
    .await
}

/// The projects the user is a member of and may read the code of, with a map of their default
/// branch, where a pipeline of that branch failed since `since` (not Forgust's own): the latest
/// failure first, `limit` at most.
pub async fn failing_projects(e: impl PgExecutor<'_>, user_id: i64, since: chrono::DateTime<chrono::Utc>, limit: i64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        r#"SELECT p.id
             FROM listed_project_authorizations a
             JOIN projects p ON p.id = a.project_id AND p.archived_at IS NULL
             JOIN smart_view_settings s ON s.project_id = p.id AND s.enabled
            -- among its newest, as `ci::last_jobs` reads them
            CROSS JOIN LATERAL (
                SELECT max(c.id) AS id
                  FROM (SELECT q.id, q.status, q.created_at FROM ci_pipelines q
                         WHERE q.project_id = p.id AND q.ref = p.default_branch AND NOT q.tag AND NOT is_system_source(q.source)
                         ORDER BY q.id DESC LIMIT 200) c
                 WHERE c.status = 'failed' AND c.created_at > $2) f
            WHERE a.user_id = $1 AND (a.access_level >= 20 OR p.visibility > 0) AND f.id IS NOT NULL
              AND EXISTS (SELECT 1 FROM smart_view_maps m WHERE m.project_id = p.id AND m.merge_request_id IS NULL AND m.state = 'ready')
            ORDER BY f.id DESC LIMIT $3"#,
        user_id,
        since,
        limit
    )
    .fetch_all(e)
    .await
}

/// Forget a project's maps (the Smart View turned off): the jobs of those still to make find
/// them gone.
pub async fn drop_project(e: impl PgExecutor<'_>, project_id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM smart_view_maps WHERE project_id = $1", project_id).execute(e).await?;
    Ok(())
}

/// Forget the maps nothing shows any more: of merge requests merged or closed,
/// and of a branch that is no longer the default one.
pub async fn drop_outdated(e: impl PgExecutor<'_>) -> Result<()> {
    sqlx::query!(
        "DELETE FROM smart_view_maps m
          WHERE EXISTS (SELECT 1 FROM merge_requests mr WHERE mr.id = m.merge_request_id AND mr.state <> 'opened')
             OR (m.merge_request_id IS NULL
                 AND EXISTS (SELECT 1 FROM projects p WHERE p.id = m.project_id AND p.default_branch IS DISTINCT FROM m.git_ref))"
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Commits still being mapped `secs` after their job began, or a day after they were taken when
/// it never did: their job is gone (the server stopped under it and its retry, or an
/// administrator deleted it).
pub async fn stale(e: impl PgExecutor<'_>, secs: f64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM smart_view_maps
          WHERE state = 'pending'
            AND (started_at < now() - make_interval(secs => $1) OR (started_at IS NULL AND created_at < now() - interval '1 day'))",
        secs
    )
    .fetch_all(e)
    .await
}

/// A commit that changed the map, to keep.
#[derive(Debug, Clone)]
pub struct NewChapter {
    pub sha: String,
    /// The default branch's merge that brought its changes, when it was made on the branch merged.
    pub merge_sha: Option<String>,
    pub author_name: String,
    pub author_email: String,
    /// When its changes reached the default branch, in seconds since 1970.
    pub at: i64,
    pub title: String,
    /// assay's `Changes`, as JSON.
    pub changes: String,
}

/// What a job read of a default branch's history, up to `head`.
#[derive(Debug, Clone, Copy)]
pub struct ReadHistory<'a> {
    pub git_ref: &'a str,
    pub head: &'a str,
    /// The last commit kept it read on from; none: it read it whole.
    pub since: Option<&'a str>,
    /// Where it starts (a commit, its time) when it does not reach the first commit.
    pub start: Option<(&'a str, i64)>,
    pub chapters: &'a [NewChapter],
    pub engine: i32,
}

/// Keep what a job read of the default branch's history. Read on from `since`, its chapters follow
/// those kept; when another job's were kept meanwhile, nothing is (false). Read whole, they take
/// the place of all those kept.
pub async fn keep_history(tx: &mut sqlx::PgConnection, project_id: i64, read: ReadHistory<'_>) -> Result<bool> {
    let ReadHistory { git_ref, head, since, start, chapters, engine } = read;
    match since {
        Some(since) => {
            let moved = sqlx::query!(
                "UPDATE smart_view_history SET head = $4, engine = $5, updated_at = now() WHERE project_id = $1 AND git_ref = $2 AND head = $3",
                project_id,
                git_ref,
                since,
                head,
                engine
            )
            .execute(&mut *tx)
            .await?;
            if moved.rows_affected() == 0 {
                return Ok(false);
            }
        }
        None => {
            sqlx::query!(
                "INSERT INTO smart_view_history (project_id, git_ref, head, start_sha, start_at, engine)
                 VALUES ($1, $2, $3, $4, to_timestamp($5), $6)
                 ON CONFLICT (project_id) DO UPDATE
                   SET git_ref = EXCLUDED.git_ref, head = EXCLUDED.head, start_sha = EXCLUDED.start_sha,
                       start_at = EXCLUDED.start_at, engine = EXCLUDED.engine, updated_at = now()",
                project_id,
                git_ref,
                head,
                start.map(|(sha, _)| sha),
                start.map(|(_, at)| at as f64),
                engine
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query!("DELETE FROM smart_view_chapters WHERE project_id = $1", project_id).execute(&mut *tx).await?;
        }
    }
    let column = |f: fn(&NewChapter) -> String| chapters.iter().map(f).collect::<Vec<String>>();
    // in their order, which the ids keep
    sqlx::query!(
        "INSERT INTO smart_view_chapters (project_id, sha, merge_sha, author_name, author_email, at, title, changes)
         SELECT $1, u.sha, NULLIF(u.merge_sha, ''), u.author_name, u.author_email, to_timestamp(u.at), u.title, u.changes::jsonb
           FROM UNNEST($2::text[], $3::text[], $4::text[], $5::text[], $6::bigint[], $7::text[], $8::text[])
                WITH ORDINALITY AS u(sha, merge_sha, author_name, author_email, at, title, changes, n)
          ORDER BY u.n",
        project_id,
        &column(|c| c.sha.clone()),
        &column(|c| c.merge_sha.clone().unwrap_or_default()),
        &column(|c| c.author_name.clone()),
        &column(|c| c.author_email.clone()),
        &chapters.iter().map(|c| c.at).collect::<Vec<i64>>(),
        &column(|c| c.title.clone()),
        &column(|c| c.changes.clone())
    )
    .execute(&mut *tx)
    .await?;
    Ok(true)
}

/// The history kept of a project's default branch.
#[derive(Debug, Clone)]
pub struct History {
    pub git_ref: String,
    pub head: String,
    /// Where it starts when it does not reach the first commit.
    pub start_sha: Option<String>,
    pub start_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The engine that read it last.
    pub engine: i32,
}

pub async fn history(e: impl PgExecutor<'_>, project_id: i64) -> Result<Option<History>> {
    sqlx::query_as!(History, "SELECT git_ref, head, start_sha, start_at, engine FROM smart_view_history WHERE project_id = $1", project_id)
        .fetch_optional(e)
        .await
}

/// A commit that changed the map, with the merge request merged as it (a squash) or as its merge:
/// its title, its description, and its id (its comments are counted as everywhere else).
#[derive(Debug, Clone)]
pub struct Chapter {
    pub sha: String,
    pub merge_sha: Option<String>,
    pub author_name: String,
    pub author_email: String,
    pub at: chrono::DateTime<chrono::Utc>,
    pub title: String,
    pub changes: serde_json::Value,
    pub mr_iid: Option<i64>,
    pub mr_title: Option<String>,
    pub mr_description: Option<String>,
    pub mr_id: Option<i64>,
}

/// The chapters kept of a project's history, oldest first.
pub async fn chapters(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<Chapter>> {
    sqlx::query_as!(
        Chapter,
        r#"SELECT c.sha, c.merge_sha, c.author_name, c.author_email, c.at, c.title, c.changes,
                  mr.iid AS "mr_iid?", mr.title AS "mr_title?", mr.description AS "mr_description?", mr.id AS "mr_id?"
             FROM smart_view_chapters c
             LEFT JOIN LATERAL (
                  SELECT m.id, m.iid, m.title, m.description
                    FROM merge_requests m
                   WHERE m.project_id = c.project_id AND m.state = 'merged' AND m.merge_commit_sha IN (c.sha, c.merge_sha)
                   -- the merge request of the commit itself first: a squash merged into a release branch
                   ORDER BY m.merge_commit_sha = c.sha DESC, m.id DESC
                   LIMIT 1
             ) mr ON true
            WHERE c.project_id = $1
            ORDER BY c.id"#,
        project_id
    )
    .fetch_all(e)
    .await
}

/// A commit that changed the map: its title and what it changed, without the merge request it came by.
#[derive(Debug, Clone)]
pub struct ChapterAlone {
    pub sha: String,
    pub merge_sha: Option<String>,
    pub title: String,
    pub changes: serde_json::Value,
}

/// The chapters of this branch's history, oldest first, when one of these commits has one, itself or as
/// the merge that brought it; else none, as when the history kept is another branch's.
pub async fn chapters_with(e: impl PgExecutor<'_>, project_id: i64, git_ref: &str, commits: &[String]) -> Result<Vec<ChapterAlone>> {
    sqlx::query_as!(
        ChapterAlone,
        "SELECT c.sha, c.merge_sha, c.title, c.changes
           FROM smart_view_chapters c
           JOIN smart_view_history h ON h.project_id = c.project_id AND h.git_ref = $2
          WHERE c.project_id = $1
            AND EXISTS (SELECT 1 FROM smart_view_chapters x
                         WHERE x.project_id = $1 AND (x.sha = ANY($3) OR x.merge_sha = ANY($3)))
          ORDER BY c.id",
        project_id,
        git_ref,
        commits
    )
    .fetch_all(e)
    .await
}

/// Forget a project's history (the Smart View turned off).
pub async fn drop_history(e: impl PgExecutor<'_>, project_id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM smart_view_history WHERE project_id = $1", project_id).execute(e).await?;
    Ok(())
}
