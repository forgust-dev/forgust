//! CI analytics (FOR-41): how long pipelines take and how often they pass,
//! which jobs fail or are slow, how long jobs wait for a runner, what the
//! artifacts weigh, and line coverage over time. For a set of projects (one
//! for a project's page, the readable ones of a group for a group's).
//!
//! Forgust's own pipelines (dependency updates, scanners, AI review, SBOM,
//! Smart View) and child pipelines are left out; a job counts by its latest
//! attempt.

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::PgExecutor;

use crate::Result;

/// Which pipelines: of every ref, of the default branch, of merge requests,
/// of tags, or of the other branches.
pub const REF_KINDS: &[&str] = &["all", "default", "merge_request", "tag", "other"];

/// A duration over the runs it was measured on, in seconds.
#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
pub struct Spread {
    pub count: i64,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct PipelineTotals {
    pub total: i64,
    pub success: i64,
    pub failed: i64,
    /// Canceled, skipped, still running or waiting.
    pub other: i64,
    /// Of the pipelines that passed or failed: from their start to their end.
    pub duration: Spread,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct CiWeek {
    pub week: NaiveDate,
    pub success: i64,
    pub failed: i64,
    pub other: i64,
    pub duration_p50: Option<f64>,
    pub duration_p95: Option<f64>,
    /// Artifacts (not job logs) uploaded that week, in bytes.
    pub artifact_bytes: i64,
}

/// A job, by name, over the period.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct JobStats {
    pub name: String,
    pub stage: String,
    /// Latest attempts that passed or failed.
    pub runs: i64,
    pub failed: i64,
    /// Failed where failing is allowed (`allow_failure`): the pipeline passes.
    pub allowed_failures: i64,
    pub duration: Spread,
}

/// A stage, by name: from its first job's start to its last job's end, per pipeline.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct StageStats {
    pub stage: String,
    pub duration: Spread,
}

/// How long jobs waited for a runner (from pending to picked up), by the tags they asked for.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct QueueTime {
    /// The job's tags, sorted; none: any runner that takes untagged jobs.
    pub tags: Vec<String>,
    pub wait: Spread,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct CiAnalytics {
    pub since: DateTime<Utc>,
    pub ref_kind: String,
    pub pipelines: PipelineTotals,
    /// Every week of the period, oldest first, named by its Monday.
    pub weeks: Vec<CiWeek>,
    /// The jobs that ran most, at most 100.
    pub jobs: Vec<JobStats>,
    pub stages: Vec<StageStats>,
    pub queue: Vec<QueueTime>,
    /// The newest pipeline of the default branch that passed: its critical path is shown.
    pub latest_default_pipeline_iid: Option<i64>,
}

fn spread(count: i64, p50: Option<f64>, p95: Option<f64>) -> Spread {
    Spread { count, p50, p95 }
}

pub async fn pipeline_totals(e: impl PgExecutor<'_>, projects: &[i64], since: DateTime<Utc>, kind: &str) -> Result<PipelineTotals> {
    let r = sqlx::query!(
        r#"WITH pl AS (
             SELECT p.status, EXTRACT(EPOCH FROM p.finished_at - p.started_at)::float8 AS secs
               FROM ci_pipelines p JOIN projects pr ON pr.id = p.project_id
              WHERE p.project_id = ANY($1) AND p.created_at >= $2
                AND NOT is_system_source(p.source) AND p.source <> 'parent_pipeline'
                AND CASE $3::text
                      WHEN 'all' THEN true
                      WHEN 'tag' THEN p.tag
                      WHEN 'merge_request' THEN p.merge_request_id IS NOT NULL
                      WHEN 'default' THEN NOT p.tag AND p.merge_request_id IS NULL AND p.ref = pr.default_branch
                      ELSE NOT p.tag AND p.merge_request_id IS NULL AND p.ref IS DISTINCT FROM pr.default_branch
                    END
           )
           SELECT count(*) AS "total!",
                  count(*) FILTER (WHERE status = 'success') AS "success!",
                  count(*) FILTER (WHERE status = 'failed') AS "failed!",
                  count(secs) FILTER (WHERE status IN ('success', 'failed')) AS "timed!",
                  percentile_cont(0.5) WITHIN GROUP (ORDER BY secs) FILTER (WHERE status IN ('success', 'failed')) AS p50,
                  percentile_cont(0.95) WITHIN GROUP (ORDER BY secs) FILTER (WHERE status IN ('success', 'failed')) AS p95
             FROM pl"#,
        projects,
        since,
        kind
    )
    .fetch_one(e)
    .await?;
    Ok(PipelineTotals {
        total: r.total,
        success: r.success,
        failed: r.failed,
        other: r.total - r.success - r.failed,
        duration: spread(r.timed, r.p50, r.p95),
    })
}

pub async fn ci_weeks(e: impl PgExecutor<'_>, projects: &[i64], since: DateTime<Utc>, kind: &str) -> Result<Vec<CiWeek>> {
    let rows = sqlx::query!(
        r#"WITH weeks AS (
             SELECT generate_series(date_trunc('week', $2::timestamptz), date_trunc('week', now()), interval '1 week') AS w
           ), pl AS (
             SELECT date_trunc('week', p.created_at) AS w, p.status,
                    EXTRACT(EPOCH FROM p.finished_at - p.started_at)::float8 AS secs
               FROM ci_pipelines p JOIN projects pr ON pr.id = p.project_id
              WHERE p.project_id = ANY($1) AND p.created_at >= $2
                AND NOT is_system_source(p.source) AND p.source <> 'parent_pipeline'
                AND CASE $3::text
                      WHEN 'all' THEN true
                      WHEN 'tag' THEN p.tag
                      WHEN 'merge_request' THEN p.merge_request_id IS NOT NULL
                      WHEN 'default' THEN NOT p.tag AND p.merge_request_id IS NULL AND p.ref = pr.default_branch
                      ELSE NOT p.tag AND p.merge_request_id IS NULL AND p.ref IS DISTINCT FROM pr.default_branch
                    END
           ), byweek AS (
             SELECT w, count(*) FILTER (WHERE status = 'success') AS success,
                    count(*) FILTER (WHERE status = 'failed') AS failed,
                    count(*) FILTER (WHERE status NOT IN ('success', 'failed')) AS other,
                    percentile_cont(0.5) WITHIN GROUP (ORDER BY secs) FILTER (WHERE status IN ('success', 'failed')) AS p50,
                    percentile_cont(0.95) WITHIN GROUP (ORDER BY secs) FILTER (WHERE status IN ('success', 'failed')) AS p95
               FROM pl GROUP BY w
           ), art AS (
             SELECT date_trunc('week', a.created_at) AS w, sum(a.size)::bigint AS bytes
               FROM ci_job_artifacts a
               JOIN ci_builds b ON b.id = a.build_id
               JOIN ci_pipelines p ON p.id = b.pipeline_id
               JOIN projects pr ON pr.id = p.project_id
              WHERE a.project_id = ANY($1) AND a.created_at >= $2 AND a.file_type <> 'trace'
                AND NOT is_system_source(p.source) AND p.source <> 'parent_pipeline'
                AND CASE $3::text
                      WHEN 'all' THEN true
                      WHEN 'tag' THEN p.tag
                      WHEN 'merge_request' THEN p.merge_request_id IS NOT NULL
                      WHEN 'default' THEN NOT p.tag AND p.merge_request_id IS NULL AND p.ref = pr.default_branch
                      ELSE NOT p.tag AND p.merge_request_id IS NULL AND p.ref IS DISTINCT FROM pr.default_branch
                    END
              GROUP BY 1
           )
           SELECT weeks.w::date AS "week!", COALESCE(b.success, 0) AS "success!", COALESCE(b.failed, 0) AS "failed!",
                  COALESCE(b.other, 0) AS "other!", b.p50, b.p95, COALESCE(art.bytes, 0) AS "bytes!"
             FROM weeks LEFT JOIN byweek b ON b.w = weeks.w LEFT JOIN art ON art.w = weeks.w
            ORDER BY weeks.w"#,
        projects,
        since,
        kind
    )
    .fetch_all(e)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| CiWeek {
            week: r.week,
            success: r.success,
            failed: r.failed,
            other: r.other,
            duration_p50: r.p50,
            duration_p95: r.p95,
            artifact_bytes: r.bytes,
        })
        .collect())
}

pub async fn job_stats(e: impl PgExecutor<'_>, projects: &[i64], since: DateTime<Utc>, kind: &str) -> Result<Vec<JobStats>> {
    let rows = sqlx::query!(
        r#"SELECT b.name AS "name!", mode() WITHIN GROUP (ORDER BY b.stage) AS "stage!", count(*) AS "runs!",
                  count(*) FILTER (WHERE b.status = 'failed' AND NOT b.allow_failure) AS "failed!",
                  count(*) FILTER (WHERE b.status = 'failed' AND b.allow_failure) AS "allowed!",
                  count(b.started_at) AS "timed!",
                  percentile_cont(0.5) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM b.finished_at - b.started_at)::float8) AS p50,
                  percentile_cont(0.95) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM b.finished_at - b.started_at)::float8) AS p95
             FROM ci_builds b
             JOIN ci_pipelines p ON p.id = b.pipeline_id
             JOIN projects pr ON pr.id = p.project_id
            WHERE b.project_id = ANY($1) AND b.created_at >= $2 AND NOT b.retried AND b.status IN ('success', 'failed')
              AND NOT is_system_source(p.source) AND p.source <> 'parent_pipeline'
              AND CASE $3::text
                    WHEN 'all' THEN true
                    WHEN 'tag' THEN p.tag
                    WHEN 'merge_request' THEN p.merge_request_id IS NOT NULL
                    WHEN 'default' THEN NOT p.tag AND p.merge_request_id IS NULL AND p.ref = pr.default_branch
                    ELSE NOT p.tag AND p.merge_request_id IS NULL AND p.ref IS DISTINCT FROM pr.default_branch
                  END
            GROUP BY b.name ORDER BY count(*) DESC, b.name LIMIT 100"#,
        projects,
        since,
        kind
    )
    .fetch_all(e)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| JobStats {
            name: r.name,
            stage: r.stage,
            runs: r.runs,
            failed: r.failed,
            allowed_failures: r.allowed,
            duration: spread(r.timed, r.p50, r.p95),
        })
        .collect())
}

pub async fn stage_stats(e: impl PgExecutor<'_>, projects: &[i64], since: DateTime<Utc>, kind: &str) -> Result<Vec<StageStats>> {
    let rows = sqlx::query!(
        r#"WITH s AS (
             SELECT b.stage, min(b.stage_idx) AS idx,
                    EXTRACT(EPOCH FROM max(b.finished_at) - min(b.started_at))::float8 AS secs
               FROM ci_builds b
               JOIN ci_pipelines p ON p.id = b.pipeline_id
               JOIN projects pr ON pr.id = p.project_id
              WHERE b.project_id = ANY($1) AND b.created_at >= $2 AND NOT b.retried
                AND b.started_at IS NOT NULL AND b.finished_at IS NOT NULL
                AND NOT is_system_source(p.source) AND p.source <> 'parent_pipeline'
                AND CASE $3::text
                      WHEN 'all' THEN true
                      WHEN 'tag' THEN p.tag
                      WHEN 'merge_request' THEN p.merge_request_id IS NOT NULL
                      WHEN 'default' THEN NOT p.tag AND p.merge_request_id IS NULL AND p.ref = pr.default_branch
                      ELSE NOT p.tag AND p.merge_request_id IS NULL AND p.ref IS DISTINCT FROM pr.default_branch
                    END
              GROUP BY b.pipeline_id, b.stage
           )
           SELECT stage AS "stage!", count(*) AS "count!",
                  percentile_cont(0.5) WITHIN GROUP (ORDER BY secs) AS p50,
                  percentile_cont(0.95) WITHIN GROUP (ORDER BY secs) AS p95
             FROM s GROUP BY stage ORDER BY min(idx), stage LIMIT 50"#,
        projects,
        since,
        kind
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| StageStats { stage: r.stage, duration: spread(r.count, r.p50, r.p95) }).collect())
}

/// Runner wait by tags: of these projects' pipelines of a ref kind (Forgust's own
/// and child pipelines left out), or of every job (`None`, for administrators:
/// the runners wait for all of them).
pub async fn queue_times(e: impl PgExecutor<'_>, projects: Option<&[i64]>, since: DateTime<Utc>, kind: Option<&str>) -> Result<Vec<QueueTime>> {
    let rows = sqlx::query!(
        r#"SELECT ARRAY(SELECT t FROM unnest(b.tags) t ORDER BY t) AS "tags!",
                  count(*) AS "count!",
                  percentile_cont(0.5) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM b.started_at - b.queued_at)::float8) AS p50,
                  percentile_cont(0.95) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM b.started_at - b.queued_at)::float8) AS p95
             FROM ci_builds b
             JOIN ci_pipelines p ON p.id = b.pipeline_id
             JOIN projects pr ON pr.id = p.project_id
            WHERE ($1::bigint[] IS NULL OR b.project_id = ANY($1)) AND b.created_at >= $2
              AND b.queued_at IS NOT NULL AND b.started_at IS NOT NULL AND b.runner_id IS NOT NULL
              AND ($3::text IS NULL OR (NOT is_system_source(p.source) AND p.source <> 'parent_pipeline'
                AND CASE $3::text
                        WHEN 'all' THEN true
                        WHEN 'tag' THEN p.tag
                        WHEN 'merge_request' THEN p.merge_request_id IS NOT NULL
                        WHEN 'default' THEN NOT p.tag AND p.merge_request_id IS NULL AND p.ref = pr.default_branch
                        ELSE NOT p.tag AND p.merge_request_id IS NULL AND p.ref IS DISTINCT FROM pr.default_branch
                  END))
            GROUP BY 1 ORDER BY 2 DESC LIMIT 20"#,
        projects as Option<&[i64]>,
        since,
        kind
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| QueueTime { tags: r.tags, wait: spread(r.count, r.p50, r.p95) }).collect())
}

/// The newest pipeline of a project's default branch that passed.
pub async fn latest_default_pipeline(e: impl PgExecutor<'_>, project_id: i64) -> Result<Option<i64>> {
    sqlx::query_scalar!(
        r#"SELECT p.iid FROM ci_pipelines p JOIN projects pr ON pr.id = p.project_id
            WHERE p.project_id = $1 AND p.status = 'success' AND NOT p.tag AND p.merge_request_id IS NULL
              AND p.ref = pr.default_branch AND NOT is_system_source(p.source) AND p.source <> 'parent_pipeline'
            ORDER BY p.id DESC LIMIT 1"#,
        project_id
    )
    .fetch_optional(e)
    .await
}

pub async fn ci_analytics(db: &sqlx::PgPool, projects: &[i64], since: DateTime<Utc>, kind: &str) -> Result<CiAnalytics> {
    Ok(CiAnalytics {
        since,
        ref_kind: kind.to_string(),
        pipelines: pipeline_totals(db, projects, since, kind).await?,
        weeks: ci_weeks(db, projects, since, kind).await?,
        jobs: job_stats(db, projects, since, kind).await?,
        stages: stage_stats(db, projects, since, kind).await?,
        queue: queue_times(db, Some(projects), since, Some(kind)).await?,
        latest_default_pipeline_iid: match projects {
            [one] => latest_default_pipeline(db, *one).await?,
            _ => None,
        },
    })
}

// ------------------------------------------------------------------ coverage

/// Recount a pipeline's line coverage from its latest jobs' reports (after one is read).
pub async fn refresh_pipeline_coverage(e: impl PgExecutor<'_>, pipeline_id: i64) -> Result<()> {
    sqlx::query!(
        r#"WITH x AS (
             SELECT f.path, u.line, max(u.hit) AS hit
               FROM ci_build_coverage_files f
               JOIN ci_builds b ON b.id = f.build_id AND NOT b.retried
              CROSS JOIN LATERAL unnest(f.lines, f.hits) AS u(line, hit)
              WHERE f.pipeline_id = $1
              GROUP BY f.path, u.line
           ), t AS (
             SELECT count(*)::int AS lines, (count(*) FILTER (WHERE hit > 0))::int AS covered FROM x
           ), up AS (
             INSERT INTO ci_pipeline_coverage (pipeline_id, lines, covered)
             SELECT $1, lines, covered FROM t WHERE lines > 0
             ON CONFLICT (pipeline_id) DO UPDATE SET lines = EXCLUDED.lines, covered = EXCLUDED.covered, updated_at = now()
           )
           DELETE FROM ci_pipeline_coverage WHERE pipeline_id = $1 AND (SELECT lines FROM t) = 0"#,
        pipeline_id
    )
    .execute(e)
    .await?;
    Ok(())
}

/// One pipeline's coverage: the average of what its jobs read from their
/// logs (`coverage:`), and the lines of its coverage reports.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct CoveragePoint {
    pub pipeline_iid: i64,
    pub finished_at: DateTime<Utc>,
    /// Percent, from the job logs.
    pub coverage: Option<f64>,
    pub lines: Option<i32>,
    pub covered: Option<i32>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct CoverageDay {
    pub day: NaiveDate,
    #[serde(flatten)]
    pub point: CoveragePoint,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct JobCoverageDay {
    pub day: NaiveDate,
    pub coverage: f64,
}

/// One job's log coverage per day, when several jobs report one.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct JobCoverage {
    pub name: String,
    pub days: Vec<JobCoverageDay>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct TagCoverage {
    pub tag: String,
    #[serde(flatten)]
    pub point: CoveragePoint,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct CoverageHistory {
    pub since: DateTime<Utc>,
    /// The default branch: per day, its last finished pipeline with a coverage, oldest first.
    pub days: Vec<CoverageDay>,
    /// Per job, when more than one job of those pipelines reports a coverage.
    pub jobs: Vec<JobCoverage>,
    /// The newest tags with a coverage, newest first (at most 20).
    pub tags: Vec<TagCoverage>,
}

pub async fn coverage_history(db: &sqlx::PgPool, project_id: i64, since: DateTime<Utc>) -> Result<CoverageHistory> {
    let days = sqlx::query!(
        r#"WITH pl AS (
             SELECT p.id, p.iid, p.finished_at, (p.finished_at AT TIME ZONE 'UTC')::date AS day,
                    (SELECT avg(b.coverage) FROM ci_builds b WHERE b.pipeline_id = p.id AND NOT b.retried AND b.coverage IS NOT NULL) AS log,
                    c.lines, c.covered
               FROM ci_pipelines p
               JOIN projects pr ON pr.id = p.project_id
               LEFT JOIN ci_pipeline_coverage c ON c.pipeline_id = p.id
              WHERE p.project_id = $1 AND p.created_at >= $2::timestamptz - interval '7 days' AND p.finished_at >= $2
                AND p.status IN ('success', 'failed') AND NOT p.tag AND p.merge_request_id IS NULL
                AND p.ref = pr.default_branch AND NOT is_system_source(p.source) AND p.source <> 'parent_pipeline'
           )
           SELECT DISTINCT ON (day) id AS "id!", day AS "day!", iid AS "iid!", finished_at AS "finished_at!", log, lines AS "lines?", covered AS "covered?"
             FROM pl WHERE log IS NOT NULL OR lines IS NOT NULL
            ORDER BY day, finished_at DESC"#,
        project_id,
        since
    )
    .fetch_all(db)
    .await?;
    let ids: Vec<i64> = days.iter().map(|d| d.id).collect();
    let by_job = sqlx::query!(
        r#"SELECT pipeline_id, name, coverage AS "coverage!" FROM ci_builds
            WHERE pipeline_id = ANY($1) AND NOT retried AND coverage IS NOT NULL ORDER BY name, pipeline_id"#,
        &ids
    )
    .fetch_all(db)
    .await?;
    let day_of: std::collections::HashMap<i64, NaiveDate> = days.iter().map(|d| (d.id, d.day)).collect();
    let mut jobs: Vec<JobCoverage> = vec![];
    for r in by_job {
        let Some(&day) = day_of.get(&r.pipeline_id) else { continue };
        match jobs.last_mut() {
            Some(j) if j.name == r.name => j.days.push(JobCoverageDay { day, coverage: r.coverage }),
            _ => jobs.push(JobCoverage { name: r.name, days: vec![JobCoverageDay { day, coverage: r.coverage }] }),
        }
    }
    for j in &mut jobs {
        j.days.sort_by_key(|d| d.day);
    }
    if jobs.len() < 2 {
        jobs.clear();
    }
    let tags = sqlx::query!(
        r#"SELECT * FROM (
             SELECT DISTINCT ON (p.ref) p.ref AS "tag!", p.iid AS "iid!", p.finished_at AS "finished_at!",
                    (SELECT avg(b.coverage) FROM ci_builds b WHERE b.pipeline_id = p.id AND NOT b.retried AND b.coverage IS NOT NULL) AS log,
                    c.lines AS "lines?", c.covered AS "covered?"
               FROM ci_pipelines p LEFT JOIN ci_pipeline_coverage c ON c.pipeline_id = p.id
              WHERE p.project_id = $1 AND p.tag AND p.status = 'success' AND p.finished_at IS NOT NULL
                AND NOT is_system_source(p.source) AND p.source <> 'parent_pipeline'
              ORDER BY p.ref, p.id DESC
           ) t WHERE log IS NOT NULL OR "lines?" IS NOT NULL
           ORDER BY "finished_at!" DESC LIMIT 20"#,
        project_id
    )
    .fetch_all(db)
    .await?;
    Ok(CoverageHistory {
        since,
        days: days
            .into_iter()
            .map(|d| CoverageDay {
                day: d.day,
                point: CoveragePoint {
                    pipeline_iid: d.iid,
                    finished_at: d.finished_at,
                    coverage: d.log,
                    lines: d.lines,
                    covered: d.covered,
                },
            })
            .collect(),
        jobs,
        tags: tags
            .into_iter()
            .map(|t| TagCoverage {
                tag: t.tag,
                point: CoveragePoint {
                    pipeline_iid: t.iid,
                    finished_at: t.finished_at,
                    coverage: t.log,
                    lines: t.lines,
                    covered: t.covered,
                },
            })
            .collect(),
    })
}
