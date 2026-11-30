//! A project's health, from what the database holds: how fast issues and
//! merge requests get an answer, a review, a merge; how old the open ones
//! are; how often it releases.
//!
//! The same numbers for every viewer: confidential issues and internal notes
//! are left out, and so is what bots wrote (any account that is not a person):
//! a bot's issue or merge request is not counted, nor is a bot's comment an
//! answer. Imported items count, with their dates on the source forge; a
//! person is their account, or the name the import kept when they have none.

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::PgExecutor;

use crate::Result;

/// How long something took, over the items it happened to.
#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
pub struct Timing {
    /// Items it happened to.
    pub count: i64,
    /// Median, in seconds.
    pub p50: Option<f64>,
    /// 90th percentile, in seconds.
    pub p90: Option<f64>,
}

/// Open items by age.
#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
pub struct OpenAge {
    /// Opened in the last 7 days.
    pub week: i64,
    /// 7 to 30 days.
    pub month: i64,
    /// 30 to 90 days.
    pub quarter: i64,
    /// 90 days to a year.
    pub year: i64,
    /// Over a year.
    pub older: i64,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct IssueHealth {
    /// Opened in the period.
    pub opened: i64,
    /// Closed in the period (and still closed).
    pub closed: i64,
    /// Opened in the period: until someone other than the author commented or closed it.
    pub first_response: Timing,
    /// Opened in the period, still open, and no one else has answered.
    pub waiting: i64,
    /// Every open issue, by age.
    pub open_age: OpenAge,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct MergeRequestHealth {
    /// Opened in the period.
    pub opened: i64,
    /// Merged in the period.
    pub merged: i64,
    /// Closed without merging in the period.
    pub closed: i64,
    /// Opened in the period: until someone other than the author commented,
    /// approved, asked for changes, closed or merged it.
    pub first_response: Timing,
    /// Opened in the period: until someone other than the author approved,
    /// asked for changes, commented on a line of the diff, or merged it.
    pub first_review: Timing,
    /// Merged in the period: from opening to merge.
    pub time_to_merge: Timing,
    /// Opened in the period, still open, and not reviewed yet.
    pub waiting_review: i64,
    /// Every open merge request, by age.
    pub open_age: OpenAge,
}

/// One week (from Monday) of activity.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct HealthWeek {
    pub week: NaiveDate,
    pub issues_opened: i64,
    pub issues_closed: i64,
    pub merge_requests_opened: i64,
    pub merge_requests_merged: i64,
    /// Median time to merge of the merge requests merged that week, in seconds.
    pub merge_p50: Option<f64>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ReleasePoint {
    pub tag_name: String,
    pub released_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ReleaseCadence {
    /// Released in the period.
    pub count: i64,
    /// Median time between two releases of the period, in seconds.
    pub interval_p50: Option<f64>,
    /// The newest release, in the period or before.
    pub latest: Option<ReleasePoint>,
    /// Releases of the period, newest first (at most 100).
    pub releases: Vec<ReleasePoint>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ProjectHealth {
    /// Start of the period (it ends now).
    pub since: DateTime<Utc>,
    pub issues: IssueHealth,
    pub merge_requests: MergeRequestHealth,
    /// Every week of the period, oldest first, named by its Monday: the first one counts from `since`
    /// only, so the weeks add up to the period's totals.
    pub weeks: Vec<HealthWeek>,
    pub releases: ReleaseCadence,
}

fn timing(count: i64, p50: Option<f64>, p90: Option<f64>) -> Timing {
    Timing { count, p50, p90 }
}

pub async fn issue_health(e: impl PgExecutor<'_>, project_id: i64, since: DateTime<Utc>) -> Result<IssueHealth> {
    let r = sqlx::query!(
        r#"WITH i AS (
             SELECT i.state, i.created_at, i.closed_at,
                    -- LEAST skips NULLs: the first comment by someone else, or their closing it
                    LEAST(
                      (SELECT min(n.created_at) FROM issue_notes n LEFT JOIN users u ON u.id = n.author_id
                        WHERE n.issue_id = i.id AND NOT n.system AND NOT n.internal
                          AND (u.id IS NULL OR u.user_type = 'human')
                          AND COALESCE(n.author_id::text, '@' || n.imported_author)
                              IS DISTINCT FROM COALESCE(i.author_id::text, '@' || i.imported_author)),
                      CASE WHEN c.user_type = 'human' AND i.closed_by IS DISTINCT FROM i.author_id THEN i.closed_at END
                    ) AS answered_at
               FROM issues i
               LEFT JOIN users a ON a.id = i.author_id
               LEFT JOIN users c ON c.id = i.closed_by
              WHERE i.project_id = $1 AND NOT i.confidential AND (a.id IS NULL OR a.user_type = 'human')
                AND (i.created_at >= $2 OR i.closed_at >= $2)
           )
           SELECT count(*) FILTER (WHERE created_at >= $2) AS "opened!",
                  count(*) FILTER (WHERE state = 'closed' AND closed_at >= $2) AS "closed!",
                  count(answered_at) FILTER (WHERE created_at >= $2) AS "answered!",
                  count(*) FILTER (WHERE created_at >= $2 AND state = 'opened' AND answered_at IS NULL) AS "waiting!",
                  percentile_cont(0.5) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM answered_at - created_at)::float8)
                    FILTER (WHERE created_at >= $2) AS p50,
                  percentile_cont(0.9) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM answered_at - created_at)::float8)
                    FILTER (WHERE created_at >= $2) AS p90
             FROM i"#,
        project_id,
        since
    )
    .fetch_one(e)
    .await?;
    Ok(IssueHealth {
        opened: r.opened,
        closed: r.closed,
        first_response: timing(r.answered, r.p50, r.p90),
        waiting: r.waiting,
        open_age: OpenAge::default(),
    })
}

pub async fn merge_request_health(e: impl PgExecutor<'_>, project_id: i64, since: DateTime<Utc>) -> Result<MergeRequestHealth> {
    let r = sqlx::query!(
        r#"WITH m AS (
             SELECT m.state, m.created_at, m.merged_at, m.closed_at,
                    LEAST(
                      (SELECT min(n.created_at) FROM notes n LEFT JOIN users u ON u.id = n.author_id
                        WHERE n.merge_request_id = m.id AND NOT n.internal
                          AND (u.id IS NULL OR u.user_type = 'human')
                          AND (NOT n.system OR n.body IN ('approved', 'requested changes', 'closed'))
                          AND COALESCE(n.author_id::text, '@' || n.imported_author)
                              IS DISTINCT FROM COALESCE(m.author_id::text, '@' || m.imported_author)),
                      CASE WHEN g.user_type = 'human' AND m.merged_by IS DISTINCT FROM m.author_id THEN m.merged_at END
                    ) AS answered_at,
                    -- a review: an approval, changes asked for, a comment on a line of the diff, a merge
                    LEAST(
                      (SELECT min(n.created_at) FROM notes n LEFT JOIN users u ON u.id = n.author_id
                        WHERE n.merge_request_id = m.id AND NOT n.internal
                          AND (u.id IS NULL OR u.user_type = 'human')
                          AND (CASE WHEN n.system THEN n.body IN ('approved', 'requested changes') ELSE n.head_sha IS NOT NULL END)
                          AND COALESCE(n.author_id::text, '@' || n.imported_author)
                              IS DISTINCT FROM COALESCE(m.author_id::text, '@' || m.imported_author)),
                      CASE WHEN g.user_type = 'human' AND m.merged_by IS DISTINCT FROM m.author_id THEN m.merged_at END
                    ) AS reviewed_at
               FROM merge_requests m
               LEFT JOIN users a ON a.id = m.author_id
               LEFT JOIN users g ON g.id = m.merged_by
              WHERE m.project_id = $1 AND (a.id IS NULL OR a.user_type = 'human')
                AND (m.created_at >= $2 OR m.merged_at >= $2 OR m.closed_at >= $2)
           )
           SELECT count(*) FILTER (WHERE created_at >= $2) AS "opened!",
                  count(*) FILTER (WHERE state = 'merged' AND merged_at >= $2) AS "merged!",
                  count(*) FILTER (WHERE state = 'closed' AND closed_at >= $2) AS "closed!",
                  count(answered_at) FILTER (WHERE created_at >= $2) AS "answered!",
                  percentile_cont(0.5) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM answered_at - created_at)::float8)
                    FILTER (WHERE created_at >= $2) AS answer_p50,
                  percentile_cont(0.9) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM answered_at - created_at)::float8)
                    FILTER (WHERE created_at >= $2) AS answer_p90,
                  count(reviewed_at) FILTER (WHERE created_at >= $2) AS "reviewed!",
                  percentile_cont(0.5) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM reviewed_at - created_at)::float8)
                    FILTER (WHERE created_at >= $2) AS review_p50,
                  percentile_cont(0.9) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM reviewed_at - created_at)::float8)
                    FILTER (WHERE created_at >= $2) AS review_p90,
                  percentile_cont(0.5) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM merged_at - created_at)::float8)
                    FILTER (WHERE state = 'merged' AND merged_at >= $2) AS merge_p50,
                  percentile_cont(0.9) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM merged_at - created_at)::float8)
                    FILTER (WHERE state = 'merged' AND merged_at >= $2) AS merge_p90,
                  count(*) FILTER (WHERE created_at >= $2 AND state = 'opened' AND reviewed_at IS NULL) AS "waiting!"
             FROM m"#,
        project_id,
        since
    )
    .fetch_one(e)
    .await?;
    Ok(MergeRequestHealth {
        opened: r.opened,
        merged: r.merged,
        closed: r.closed,
        first_response: timing(r.answered, r.answer_p50, r.answer_p90),
        first_review: timing(r.reviewed, r.review_p50, r.review_p90),
        time_to_merge: timing(r.merged, r.merge_p50, r.merge_p90),
        waiting_review: r.waiting,
        open_age: OpenAge::default(),
    })
}

/// Open issues and open merge requests by age: (issues, merge requests).
pub async fn open_age(e: impl PgExecutor<'_>, project_id: i64) -> Result<(OpenAge, OpenAge)> {
    let rows = sqlx::query!(
        r#"WITH o AS (
             SELECT 'issue' AS kind, now() - i.created_at AS age
               FROM issues i LEFT JOIN users a ON a.id = i.author_id
              WHERE i.project_id = $1 AND i.state = 'opened' AND NOT i.confidential
                AND (a.id IS NULL OR a.user_type = 'human')
             UNION ALL
             SELECT 'merge_request', now() - m.created_at
               FROM merge_requests m LEFT JOIN users a ON a.id = m.author_id
              WHERE m.project_id = $1 AND m.state = 'opened' AND (a.id IS NULL OR a.user_type = 'human')
           )
           SELECT kind AS "kind!",
                  count(*) FILTER (WHERE age < interval '7 days') AS "week!",
                  count(*) FILTER (WHERE age >= interval '7 days' AND age < interval '30 days') AS "month!",
                  count(*) FILTER (WHERE age >= interval '30 days' AND age < interval '90 days') AS "quarter!",
                  count(*) FILTER (WHERE age >= interval '90 days' AND age < interval '365 days') AS "year!",
                  count(*) FILTER (WHERE age >= interval '365 days') AS "older!"
             FROM o GROUP BY kind"#,
        project_id
    )
    .fetch_all(e)
    .await?;
    let (mut issues, mut mrs) = (OpenAge::default(), OpenAge::default());
    for r in rows {
        let a = OpenAge { week: r.week, month: r.month, quarter: r.quarter, year: r.year, older: r.older };
        if r.kind == "issue" { issues = a } else { mrs = a }
    }
    Ok((issues, mrs))
}

pub async fn weeks(e: impl PgExecutor<'_>, project_id: i64, since: DateTime<Utc>) -> Result<Vec<HealthWeek>> {
    let rows = sqlx::query!(
        r#"WITH weeks AS (
             SELECT generate_series(date_trunc('week', $2::timestamptz), date_trunc('week', now()), interval '1 week') AS w
           ), issues_of AS (
             SELECT i.created_at, i.closed_at, i.state FROM issues i LEFT JOIN users a ON a.id = i.author_id
              WHERE i.project_id = $1 AND NOT i.confidential AND (a.id IS NULL OR a.user_type = 'human')
                AND (i.created_at >= $2 OR i.closed_at >= $2)
           ), mrs_of AS (
             SELECT m.created_at, m.merged_at, m.state FROM merge_requests m LEFT JOIN users a ON a.id = m.author_id
              WHERE m.project_id = $1 AND (a.id IS NULL OR a.user_type = 'human')
                AND (m.created_at >= $2 OR m.merged_at >= $2)
           ), io AS (
             SELECT date_trunc('week', created_at) AS w, count(*) AS n FROM issues_of WHERE created_at >= $2 GROUP BY 1
           ), ic AS (
             SELECT date_trunc('week', closed_at) AS w, count(*) AS n FROM issues_of WHERE state = 'closed' AND closed_at >= $2 GROUP BY 1
           ), mo AS (
             SELECT date_trunc('week', created_at) AS w, count(*) AS n FROM mrs_of WHERE created_at >= $2 GROUP BY 1
           ), mm AS (
             SELECT date_trunc('week', merged_at) AS w, count(*) AS n,
                    percentile_cont(0.5) WITHIN GROUP (ORDER BY EXTRACT(EPOCH FROM merged_at - created_at)::float8) AS p50
               FROM mrs_of WHERE state = 'merged' AND merged_at >= $2 GROUP BY 1
           )
           SELECT weeks.w::date AS "week!",
                  COALESCE(io.n, 0) AS "issues_opened!", COALESCE(ic.n, 0) AS "issues_closed!",
                  COALESCE(mo.n, 0) AS "mrs_opened!", COALESCE(mm.n, 0) AS "mrs_merged!", mm.p50
             FROM weeks
             LEFT JOIN io ON io.w = weeks.w LEFT JOIN ic ON ic.w = weeks.w
             LEFT JOIN mo ON mo.w = weeks.w LEFT JOIN mm ON mm.w = weeks.w
            ORDER BY weeks.w"#,
        project_id,
        since
    )
    .fetch_all(e)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| HealthWeek {
            week: r.week,
            issues_opened: r.issues_opened,
            issues_closed: r.issues_closed,
            merge_requests_opened: r.mrs_opened,
            merge_requests_merged: r.mrs_merged,
            merge_p50: r.p50,
        })
        .collect())
}

pub async fn release_cadence(e: &sqlx::PgPool, project_id: i64, since: DateTime<Utc>) -> Result<ReleaseCadence> {
    let count = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM releases WHERE project_id = $1 AND released_at >= $2 AND released_at <= now()"#,
        project_id,
        since
    )
    .fetch_one(e)
    .await?;
    let interval_p50 = sqlx::query_scalar!(
        r#"SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY gap) AS p50
             FROM (SELECT EXTRACT(EPOCH FROM released_at - lag(released_at) OVER (ORDER BY released_at))::float8 AS gap
                     FROM releases WHERE project_id = $1 AND released_at >= $2 AND released_at <= now()) g"#,
        project_id,
        since
    )
    .fetch_one(e)
    .await?;
    // a period with no release still says when the last one was
    let releases = sqlx::query_as!(
        ReleasePoint,
        r#"SELECT tag_name, released_at FROM releases
            WHERE project_id = $1 AND released_at <= now() AND (released_at >= $2 OR id = (
                    SELECT id FROM releases WHERE project_id = $1 AND released_at <= now()
                     ORDER BY released_at DESC, id DESC LIMIT 1))
            ORDER BY released_at DESC, id DESC LIMIT 100"#,
        project_id,
        since
    )
    .fetch_all(e)
    .await?;
    let latest = releases.first().cloned();
    Ok(ReleaseCadence { count, interval_p50, latest, releases: releases.into_iter().filter(|r| r.released_at >= since).collect() })
}

/// Everything above, for one project and the period from `since` to now.
pub async fn project_health(db: &sqlx::PgPool, project_id: i64, since: DateTime<Utc>) -> Result<ProjectHealth> {
    let mut issues = issue_health(db, project_id, since).await?;
    let mut merge_requests = merge_request_health(db, project_id, since).await?;
    (issues.open_age, merge_requests.open_age) = open_age(db, project_id).await?;
    Ok(ProjectHealth {
        since,
        issues,
        merge_requests,
        weeks: weeks(db, project_id, since).await?,
        releases: release_cadence(db, project_id, since).await?,
    })
}
