//! AI review of merge requests: the instance's endpoint settings, per-project
//! settings, and one row per review run.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;

use crate::Result;

#[derive(Debug, Clone)]
pub struct Settings {
    pub project_id: i64,
    pub enabled: bool,
    pub bot_user_id: Option<i64>,
    pub user_id: Option<i64>,
    /// By itself when a merge request is ready: off, suggest or apply.
    pub auto_describe: String,
    pub auto_labels: String,
    pub auto_review: bool,
}

pub async fn get(e: impl PgExecutor<'_>, project_id: i64) -> Result<Option<Settings>> {
    sqlx::query_as!(
        Settings,
        "SELECT project_id, enabled, bot_user_id, user_id, auto_describe, auto_labels, auto_review FROM ai_review_settings WHERE project_id = $1",
        project_id
    )
    .fetch_optional(e)
    .await
}

/// Turn it on or off; `bot_user_id` and `user_id` are kept when None.
pub async fn set(e: impl PgExecutor<'_>, project_id: i64, enabled: bool, bot_user_id: Option<i64>, user_id: Option<i64>) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ai_review_settings (project_id, enabled, bot_user_id, user_id) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id) DO UPDATE SET enabled = $2,
             bot_user_id = coalesce($3, ai_review_settings.bot_user_id),
             user_id = coalesce($4, ai_review_settings.user_id), updated_at = now()",
        project_id,
        enabled,
        bot_user_id,
        user_id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// What the AI does by itself; None keeps it as it was.
pub async fn set_auto(
    e: impl PgExecutor<'_>,
    project_id: i64,
    describe: Option<&str>,
    labels: Option<&str>,
    review: Option<bool>,
) -> Result<Settings> {
    sqlx::query_as!(
        Settings,
        "INSERT INTO ai_review_settings AS s (project_id, enabled, auto_describe, auto_labels, auto_review)
         VALUES ($1, false, coalesce($2, 'off'), coalesce($3, 'off'), coalesce($4, false))
         ON CONFLICT (project_id) DO UPDATE SET auto_describe = coalesce($2, s.auto_describe),
             auto_labels = coalesce($3, s.auto_labels), auto_review = coalesce($4, s.auto_review), updated_at = now()
         RETURNING project_id, enabled, bot_user_id, user_id, auto_describe, auto_labels, auto_review",
        project_id,
        describe,
        labels,
        review
    )
    .fetch_one(e)
    .await
}

/// The project's bot was made again: its id, nothing else.
pub async fn set_bot(e: impl PgExecutor<'_>, project_id: i64, bot_user_id: i64) -> Result<()> {
    sqlx::query!("UPDATE ai_review_settings SET bot_user_id = $2, updated_at = now() WHERE project_id = $1", project_id, bot_user_id)
        .execute(e)
        .await?;
    Ok(())
}

/// Projects with AI review on.
pub async fn enabled_count(e: impl PgExecutor<'_>) -> Result<i64> {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM ai_review_settings WHERE enabled"#).fetch_one(e).await
}

// ------------------------------------------------------------ instance

/// The administrator's changes over the config file.
#[derive(Debug, Clone, Default)]
pub struct Instance {
    /// The fields set.
    pub overrides: serde_json::Value,
    pub api_key_enc: Option<String>,
    /// A JSON map, sealed.
    pub secret_options_enc: Option<String>,
}

pub async fn instance(e: impl PgExecutor<'_>) -> Result<Instance> {
    Ok(sqlx::query_as!(Instance, "SELECT overrides, api_key_enc, secret_options_enc FROM ai_review_instance WHERE id")
        .fetch_optional(e)
        .await?
        .unwrap_or(Instance { overrides: serde_json::json!({}), ..Default::default() }))
}

/// Save the overrides; `key` and `secrets` (sealed): None keeps what is
/// stored, Some(None) clears it.
pub async fn set_instance(
    e: impl PgExecutor<'_>,
    overrides: &serde_json::Value,
    key: Option<Option<&str>>,
    secrets: Option<Option<&str>>,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ai_review_instance (id, overrides, api_key_enc, secret_options_enc) VALUES (true, $1, $3, $5)
         ON CONFLICT (id) DO UPDATE SET overrides = $1,
             api_key_enc = CASE WHEN $2 THEN $3 ELSE ai_review_instance.api_key_enc END,
             secret_options_enc = CASE WHEN $4 THEN $5 ELSE ai_review_instance.secret_options_enc END, updated_at = now()",
        overrides,
        key.is_some(),
        key.flatten(),
        secrets.is_some(),
        secrets.flatten()
    )
    .execute(e)
    .await?;
    Ok(())
}

// ------------------------------------------------------------ runs

#[derive(Debug, Clone)]
pub struct Run {
    pub pipeline_id: i64,
    pub merge_request_id: i64,
    pub base_sha: String,
    pub head_sha: String,
    pub requested_by: Option<i64>,
    /// pending, posted, outdated or failed
    pub state: String,
    pub comments_posted: i32,
    pub comments_dropped: i32,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// review, describe, ask or labels
    pub command: String,
    pub question: Option<String>,
    /// The comment that asked.
    pub note_id: Option<i64>,
    /// That comment was internal: so is the reply.
    pub internal: bool,
    pub suggested_title: Option<String>,
    pub suggested_description: Option<String>,
    /// `/labels`' suggestion, by name.
    pub suggested_labels: Option<Vec<String>>,
    /// Nobody asked: the project has it run by itself.
    pub automatic: bool,
    /// The comment the suggestion (`/describe`, `/labels`) is posted in.
    pub suggestion_note_id: Option<i64>,
    pub applied_at: Option<DateTime<Utc>>,
}

/// What a run is asked: its command, `/ask`'s question, the comment that asked.
#[derive(Debug, Clone, Copy)]
pub struct Asked<'a> {
    pub command: &'a str,
    pub question: Option<&'a str>,
    pub note_id: Option<i64>,
    pub internal: bool,
    /// Nobody asked.
    pub automatic: bool,
}

pub async fn insert_run(
    e: impl PgExecutor<'_>,
    pipeline_id: i64,
    merge_request_id: i64,
    base_sha: &str,
    head_sha: &str,
    requested_by: i64,
    asked: Asked<'_>,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ai_review_runs (pipeline_id, merge_request_id, base_sha, head_sha, requested_by, command, question, note_id, internal, automatic)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        pipeline_id,
        merge_request_id,
        base_sha,
        head_sha,
        requested_by,
        asked.command,
        asked.question,
        asked.note_id,
        asked.internal,
        asked.automatic
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn run(e: impl PgExecutor<'_>, pipeline_id: i64) -> Result<Option<Run>> {
    sqlx::query_as!(
        Run,
        "SELECT pipeline_id, merge_request_id, base_sha, head_sha, requested_by, state, comments_posted, comments_dropped,
                error, created_at, finished_at, command, question, note_id, internal, suggested_title, suggested_description, suggested_labels, automatic, suggestion_note_id, applied_at
           FROM ai_review_runs WHERE pipeline_id = $1",
        pipeline_id
    )
    .fetch_optional(e)
    .await
}

/// A merge request's newest run of `command`.
pub async fn latest(e: impl PgExecutor<'_>, merge_request_id: i64, command: &str) -> Result<Option<Run>> {
    sqlx::query_as!(
        Run,
        "SELECT pipeline_id, merge_request_id, base_sha, head_sha, requested_by, state, comments_posted, comments_dropped,
                error, created_at, finished_at, command, question, note_id, internal, suggested_title, suggested_description, suggested_labels, automatic, suggestion_note_id, applied_at
           FROM ai_review_runs WHERE merge_request_id = $1 AND command = $2 ORDER BY created_at DESC, pipeline_id DESC LIMIT 1",
        merge_request_id,
        command
    )
    .fetch_optional(e)
    .await
}

/// Whether a run reviewed only what came since an earlier review: it starts
/// from that review's head (a whole review starts from the merge request's base).
pub async fn is_incremental(e: impl PgExecutor<'_>, merge_request_id: i64, pipeline_id: i64, base_sha: &str) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM ai_review_runs
                           WHERE merge_request_id = $1 AND pipeline_id <> $2 AND head_sha = $3 AND command = 'review') AS "x!""#,
        merge_request_id,
        pipeline_id,
        base_sha
    )
    .fetch_one(e)
    .await
}

/// The head of a merge request's newest run whose comments were posted: a
/// review asked again starts from there. Not from one that could not read all
/// it was to (its `error` says so): what it missed would never be reviewed.
pub async fn last_posted_head(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<Option<String>> {
    sqlx::query_scalar!(
        "SELECT head_sha FROM ai_review_runs WHERE merge_request_id = $1 AND state = 'posted' AND command = 'review' AND error IS NULL
          ORDER BY created_at DESC, pipeline_id DESC LIMIT 1",
        merge_request_id
    )
    .fetch_optional(e)
    .await
}

/// Record how a run ended. With `build_id` (the job whose report says so):
/// when that job is the pipeline's newest and did not settle the run already,
/// so a report read twice posts once and a retried job settles it again.
/// Without (no report): only a run still pending.
pub async fn finish(e: impl PgExecutor<'_>, pipeline_id: i64, build_id: Option<i64>, state: &str, error: Option<&str>) -> Result<bool> {
    Ok(sqlx::query!(
        "UPDATE ai_review_runs SET state = $3, comments_posted = 0, comments_dropped = 0, error = $4, finished_at = now(),
                build_id = coalesce($2, build_id)
          WHERE pipeline_id = $1
            AND CASE WHEN $2::bigint IS NULL THEN state = 'pending'
                     ELSE build_id IS DISTINCT FROM $2 AND $2 = (SELECT max(id) FROM ci_builds WHERE pipeline_id = $1) END",
        pipeline_id,
        build_id,
        state,
        error
    )
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

/// Give back a run's claim by `build_id` (its posting failed): the next read
/// of that job's report claims it again.
pub async fn unclaim(e: impl PgExecutor<'_>, pipeline_id: i64, build_id: i64) -> Result<()> {
    sqlx::query!(
        "UPDATE ai_review_runs SET state = 'pending', build_id = NULL, finished_at = NULL WHERE pipeline_id = $1 AND build_id = $2",
        pipeline_id,
        build_id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// What a posted run posted.
pub async fn set_counts(e: impl PgExecutor<'_>, pipeline_id: i64, posted: i32, dropped: i32) -> Result<()> {
    sqlx::query!(
        "UPDATE ai_review_runs SET comments_posted = $2, comments_dropped = $3 WHERE pipeline_id = $1",
        pipeline_id,
        posted,
        dropped
    )
    .execute(e)
    .await?;
    Ok(())
}

/// `/describe`'s suggestion, with the run posted, and the comment it is in (none
/// when it is applied at once): a new one (a retried job's) is not applied yet.
pub async fn set_description(e: impl PgExecutor<'_>, pipeline_id: i64, title: &str, description: &str, note_id: Option<i64>) -> Result<()> {
    sqlx::query!(
        "UPDATE ai_review_runs SET suggested_title = $2, suggested_description = $3, suggestion_note_id = $4,
                applied_by = NULL, applied_at = NULL WHERE pipeline_id = $1",
        pipeline_id,
        title,
        description,
        note_id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// `/labels`' suggestion, as [`set_description`].
pub async fn set_labels(e: impl PgExecutor<'_>, pipeline_id: i64, labels: &[String], note_id: Option<i64>) -> Result<()> {
    sqlx::query!(
        "UPDATE ai_review_runs SET suggested_labels = $2, suggestion_note_id = $3, applied_by = NULL, applied_at = NULL WHERE pipeline_id = $1",
        pipeline_id,
        labels,
        note_id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Mark a suggestion applied, and by whom (the first time).
pub async fn set_applied(e: impl PgExecutor<'_>, pipeline_id: i64, user_id: i64) -> Result<()> {
    sqlx::query!(
        "UPDATE ai_review_runs SET applied_by = $2, applied_at = now() WHERE pipeline_id = $1 AND applied_at IS NULL",
        pipeline_id,
        user_id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Whether a suggestion nobody asked for was applied to the merge request already.
pub async fn applied_by_itself(e: impl PgExecutor<'_>, merge_request_id: i64, command: &str) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM ai_review_runs
                           WHERE merge_request_id = $1 AND command = $2 AND automatic AND applied_at IS NOT NULL) AS "x!""#,
        merge_request_id,
        command
    )
    .fetch_one(e)
    .await
}

/// The command of a merge request's run going on (one at a time), if any.
pub async fn going(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<Option<String>> {
    sqlx::query_scalar!(
        "SELECT r.command FROM ai_review_runs r JOIN ci_pipelines p ON p.id = r.pipeline_id
          WHERE r.merge_request_id = $1 AND p.status = ANY($2) ORDER BY r.created_at DESC LIMIT 1",
        merge_request_id,
        crate::ci::ACTIVE as &[&str]
    )
    .fetch_optional(e)
    .await
}

/// Review pipelines not finished yet on the instance.
pub async fn active(e: impl PgExecutor<'_>) -> Result<i64> {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM ci_pipelines WHERE source = 'ai_review' AND status = ANY($1)"#,
        crate::ci::ACTIVE as &[&str]
    )
    .fetch_one(e)
    .await
}

/// Review pipelines not finished yet: (of this merge request, of the instance).
pub async fn active_counts(e: impl PgExecutor<'_>, merge_request_id: i64) -> Result<(i64, i64)> {
    let r = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE merge_request_id = $1) AS "mr!", count(*) AS "all!" FROM ci_pipelines
            WHERE source = 'ai_review' AND status = ANY($2)"#,
        merge_request_id,
        crate::ci::ACTIVE as &[&str]
    )
    .fetch_one(e)
    .await?;
    Ok((r.mr, r.all))
}

/// A project's review pipelines not finished yet.
pub async fn active_pipelines(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM ci_pipelines WHERE source = 'ai_review' AND project_id = $1 AND status = ANY($2)",
        project_id,
        crate::ci::ACTIVE as &[&str]
    )
    .fetch_all(e)
    .await
}

/// Review pipelines still unfinished after `secs` (no runner took them).
pub async fn stale(e: impl PgExecutor<'_>, secs: f64) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM ci_pipelines
          WHERE source = 'ai_review' AND created_at < now() - make_interval(secs => $1) AND status = ANY($2)",
        secs,
        crate::ci::ACTIVE as &[&str]
    )
    .fetch_all(e)
    .await
}

/// Pending runs whose pipeline ended without a report being read (canceled,
/// failed before uploading): what to mark failed, as (pipeline, merge
/// request, pipeline status).
pub async fn ended_pending(e: impl PgExecutor<'_>) -> Result<Vec<(i64, i64, String)>> {
    Ok(sqlx::query!(
        "SELECT r.pipeline_id, r.merge_request_id, p.status FROM ai_review_runs r JOIN ci_pipelines p ON p.id = r.pipeline_id
          WHERE r.state = 'pending' AND p.status <> ALL($1) AND p.finished_at < now() - interval '5 minutes'",
        crate::ci::ACTIVE as &[&str]
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| (r.pipeline_id, r.merge_request_id, r.status))
    .collect())
}

// ------------------------------------------------------------ by themselves

/// Have `commands` run by themselves on a merge request, for `user_id`: those
/// it never had, so one made a draft and ready again is not gone over twice.
/// How many were added.
pub async fn enqueue(e: impl PgExecutor<'_>, merge_request_id: i64, commands: &[String], user_id: i64) -> Result<u64> {
    Ok(sqlx::query!(
        "INSERT INTO ai_review_queue (merge_request_id, command, user_id)
         SELECT $1, c, $3 FROM unnest($2::text[]) AS c
          WHERE NOT EXISTS (SELECT 1 FROM ai_review_runs r WHERE r.merge_request_id = $1 AND r.command = c)
         ON CONFLICT DO NOTHING",
        merge_request_id,
        commands,
        user_id
    )
    .execute(e)
    .await?
    .rows_affected())
}

/// Queue an automatic run again, whose merge request moved on meanwhile.
pub async fn requeue(e: impl PgExecutor<'_>, run: &Run) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ai_review_queue (merge_request_id, command, user_id)
         SELECT $1, $2, $3::bigint WHERE $3::bigint IS NOT NULL ON CONFLICT DO NOTHING",
        run.merge_request_id,
        run.command,
        run.requested_by
    )
    .execute(e)
    .await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Queued {
    pub merge_request_id: i64,
    pub command: String,
    pub user_id: i64,
}

/// What can start now, the oldest first: one command for each merge request
/// the AI is not at work on, the first of `order`.
pub async fn next_queued(e: impl PgExecutor<'_>, order: &[&str], limit: i64) -> Result<Vec<Queued>> {
    sqlx::query_as!(
        Queued,
        r#"SELECT merge_request_id AS "merge_request_id!", command AS "command!", user_id AS "user_id!" FROM (
               SELECT DISTINCT ON (q.merge_request_id) q.merge_request_id, q.command, q.user_id, q.tried_at
                 FROM ai_review_queue q
                WHERE NOT EXISTS (SELECT 1 FROM ci_pipelines p
                                   WHERE p.merge_request_id = q.merge_request_id AND p.source = 'ai_review' AND p.status = ANY($1))
                ORDER BY q.merge_request_id, array_position($3::text[], q.command)
           ) n ORDER BY tried_at, merge_request_id LIMIT $2"#,
        crate::ci::ACTIVE as &[&str],
        limit,
        order as &[&str]
    )
    .fetch_all(e)
    .await
}

/// Whether anything waits.
pub async fn any_queued(e: impl PgExecutor<'_>) -> Result<bool> {
    sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM ai_review_queue) AS "x!""#).fetch_one(e).await
}

/// It could not start: the others go first.
pub async fn postpone(e: impl PgExecutor<'_>, merge_request_id: i64, command: &str) -> Result<()> {
    sqlx::query!("UPDATE ai_review_queue SET tried_at = now() WHERE merge_request_id = $1 AND command = $2", merge_request_id, command)
        .execute(e)
        .await?;
    Ok(())
}

pub async fn dequeue(e: impl PgExecutor<'_>, merge_request_id: i64, command: &str) -> Result<()> {
    sqlx::query!("DELETE FROM ai_review_queue WHERE merge_request_id = $1 AND command = $2", merge_request_id, command).execute(e).await?;
    Ok(())
}

/// Drop what is no longer to run: the merge request closed or a draft again,
/// the command turned off, or a day gone by without a place for it.
pub async fn prune_queue(e: impl PgExecutor<'_>) -> Result<()> {
    sqlx::query!(
        "DELETE FROM ai_review_queue q USING merge_requests m
          WHERE m.id = q.merge_request_id
            AND (m.state <> 'opened' OR m.draft OR q.created_at < now() - interval '1 day'
                 OR NOT EXISTS (SELECT 1 FROM ai_review_settings s
                                 WHERE s.project_id = m.project_id AND s.enabled
                                   AND CASE q.command WHEN 'describe' THEN s.auto_describe <> 'off'
                                                      WHEN 'labels' THEN s.auto_labels <> 'off'
                                                      ELSE s.auto_review END))"
    )
    .execute(e)
    .await?;
    Ok(())
}
