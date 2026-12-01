//! Contributors (FOR-32): who commits and who reviews, from the commit
//! rollup a background job keeps (`commit_activity`) and from merge request
//! reviews; and how long merged work waits for a release.

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::{PgConnection, PgExecutor};

use crate::Result;
use crate::analytics::Timing;

/// How far the rollup of a project went.
#[derive(Debug, Clone)]
pub struct RollupState {
    pub branch: String,
    pub head_sha: String,
    pub truncated: bool,
}

pub async fn rollup_state(e: impl PgExecutor<'_>, project_id: i64) -> Result<Option<RollupState>> {
    sqlx::query_as!(RollupState, "SELECT branch, head_sha, truncated FROM commit_activity_state WHERE project_id = $1", project_id)
        .fetch_optional(e)
        .await
}

/// Forget a project's commit counts (before counting them again from scratch).
pub async fn clear_rollup(conn: &mut PgConnection, project_id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM commit_activity WHERE project_id = $1", project_id).execute(&mut *conn).await?;
    Ok(())
}

/// One day of one author's commits.
#[derive(Debug, Clone, PartialEq)]
pub struct DayCommits {
    pub day: NaiveDate,
    pub email: String,
    pub name: String,
    pub commits: i32,
}

/// Add commits to the rollup, in one statement.
pub async fn add_commits(conn: &mut PgConnection, project_id: i64, rows: &[DayCommits]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let days: Vec<NaiveDate> = rows.iter().map(|r| r.day).collect();
    let emails: Vec<String> = rows.iter().map(|r| r.email.clone()).collect();
    let names: Vec<String> = rows.iter().map(|r| r.name.clone()).collect();
    let counts: Vec<i32> = rows.iter().map(|r| r.commits).collect();
    sqlx::query!(
        "INSERT INTO commit_activity (project_id, day, author_email, author_name, commits)
         SELECT $1, * FROM unnest($2::date[], $3::text[], $4::text[], $5::int[])
         ON CONFLICT (project_id, day, author_email)
         DO UPDATE SET commits = commit_activity.commits + EXCLUDED.commits, author_name = EXCLUDED.author_name",
        project_id,
        &days,
        &emails,
        &names,
        &counts
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub async fn set_rollup_state(conn: &mut PgConnection, project_id: i64, branch: &str, head_sha: &str, truncated: bool) -> Result<()> {
    sqlx::query!(
        "INSERT INTO commit_activity_state (project_id, branch, head_sha, truncated) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id) DO UPDATE SET branch = $2, head_sha = $3, truncated = $4, updated_at = now()",
        project_id,
        branch,
        head_sha,
        truncated
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// A release, for the merge request links: oldest first.
#[derive(Debug, Clone)]
pub struct ReleaseToScan {
    pub id: i64,
    pub tag_name: String,
    pub scanned: bool,
}

pub async fn releases_oldest_first(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<ReleaseToScan>> {
    sqlx::query_as!(
        ReleaseToScan,
        r#"SELECT r.id, r.tag_name, EXISTS (SELECT 1 FROM release_scans s WHERE s.release_id = r.id) AS "scanned!"
             FROM releases r WHERE r.project_id = $1 ORDER BY r.released_at, r.id"#,
        project_id
    )
    .fetch_all(e)
    .await
}

/// Link the merged merge requests whose merge commit is one of `shas` (and
/// that no release has yet) to a release, and mark the release looked at.
pub async fn link_release(conn: &mut PgConnection, project_id: i64, release_id: i64, shas: &[String]) -> Result<u64> {
    let n = sqlx::query!(
        "INSERT INTO merge_request_releases (merge_request_id, release_id)
         SELECT m.id, $2 FROM merge_requests m
          WHERE m.project_id = $1 AND m.state = 'merged' AND m.merge_commit_sha = ANY($3)
         ON CONFLICT (merge_request_id) DO NOTHING",
        project_id,
        release_id,
        shas
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    sqlx::query!("INSERT INTO release_scans (release_id) VALUES ($1) ON CONFLICT DO NOTHING", release_id).execute(&mut *conn).await?;
    Ok(n)
}

// ------------------------------------------------------------------ reading

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Contributor {
    /// The name in their latest commit.
    pub name: String,
    /// Their account, when one has the commit email confirmed.
    pub username: Option<String>,
    pub commits: i64,
    /// Their first commit on the default branch.
    pub first_day: NaiveDate,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ContributorWeek {
    pub week: NaiveDate,
    /// People who committed that week.
    pub active: i64,
    /// Of them, those whose first commit it was.
    pub new: i64,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ReviewerCount {
    pub username: String,
    pub name: String,
    /// Merge requests they reviewed (approved, asked for changes, commented on a line, merged).
    pub reviews: i64,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Contributors {
    pub since: DateTime<Utc>,
    /// The commits of the default branch have been counted (false right after an upgrade or a first push: counting runs in the background).
    pub counted: bool,
    /// The history is longer than the count reads: only its newest commits count.
    pub truncated: bool,
    /// Commits of the period on the default branch (merges left out).
    pub commits: i64,
    pub authors: i64,
    /// Authors whose first commit is in the period.
    pub new_authors: i64,
    /// Authors who had committed before the period too.
    pub returning_authors: i64,
    /// The fewest authors who wrote half of the period's commits.
    pub bus_factor: Option<i64>,
    /// The authors with the most commits in the period, at most 20.
    pub top: Vec<Contributor>,
    pub weeks: Vec<ContributorWeek>,
    /// Merge requests reviewed in the period, counted once per reviewer.
    pub reviews: i64,
    pub reviewers: i64,
    /// The fewest reviewers who did half of the period's reviews.
    pub review_bus_factor: Option<i64>,
    /// The reviewers with the most reviews, at most 20.
    pub top_reviewers: Vec<ReviewerCount>,
    /// Merge requests released in the period: from their merge to the release that has them.
    pub merge_to_release: Timing,
    /// Of them, fixes: a title starting with `fix` (Conventional Commits) or a `bug` label.
    pub fix_to_release: Timing,
}

/// The fewest of `counts` (largest first) that make half of their total.
pub fn bus_factor(counts: &[i64]) -> Option<i64> {
    let total: i64 = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let mut sum = 0;
    for (i, c) in counts.iter().enumerate() {
        sum += c;
        if sum * 2 >= total {
            return Some(i as i64 + 1);
        }
    }
    Some(counts.len() as i64)
}

pub async fn contributors(db: &sqlx::PgPool, projects: &[i64], since: DateTime<Utc>) -> Result<Contributors> {
    let state = sqlx::query!(
        r#"SELECT count(*) AS "n!", COALESCE(bool_or(truncated), false) AS "truncated!" FROM commit_activity_state WHERE project_id = ANY($1)"#,
        projects
    )
    .fetch_one(db)
    .await?;
    let authors = sqlx::query!(
        r#"WITH firsts AS (
             SELECT author_email, min(day) AS first FROM commit_activity WHERE project_id = ANY($1) GROUP BY author_email
           ), period AS (
             SELECT author_email, (array_agg(author_name ORDER BY day DESC))[1] AS name, sum(commits)::bigint AS commits
               FROM commit_activity WHERE project_id = ANY($1) AND day >= $2::timestamptz::date GROUP BY author_email
           )
           SELECT p.author_email AS "email!", p.name AS "name!", p.commits AS "commits!", f.first AS "first!"
             FROM period p JOIN firsts f USING (author_email)
            ORDER BY p.commits DESC, p.author_email"#,
        projects,
        since
    )
    .fetch_all(db)
    .await?;
    let weeks = sqlx::query!(
        r#"WITH firsts AS (
             SELECT author_email, min(day) AS first FROM commit_activity WHERE project_id = ANY($1) GROUP BY author_email
           ), weeks AS (
             SELECT generate_series(date_trunc('week', $2::timestamptz), date_trunc('week', now()), interval '1 week') AS w
           ), act AS (
             SELECT DISTINCT date_trunc('week', day::timestamptz) AS w, author_email
               FROM commit_activity WHERE project_id = ANY($1) AND day >= $2::timestamptz::date
           )
           SELECT weeks.w::date AS "week!", count(a.author_email) AS "active!",
                  count(a.author_email) FILTER (WHERE f.first >= weeks.w::date AND f.first >= $2::timestamptz::date) AS "new!"
             FROM weeks LEFT JOIN act a ON a.w = weeks.w LEFT JOIN firsts f ON f.author_email = a.author_email
            GROUP BY weeks.w ORDER BY weeks.w"#,
        projects,
        since
    )
    .fetch_all(db)
    .await?;
    let reviewers = sqlx::query!(
        r#"WITH ev AS (
             -- as the health page's first review: of merge requests people (not bots) opened
             SELECT n.author_id AS who, n.merge_request_id AS mr
               FROM notes n JOIN merge_requests m ON m.id = n.merge_request_id LEFT JOIN users a ON a.id = m.author_id
              WHERE m.project_id = ANY($1) AND n.created_at >= $2 AND NOT n.internal
                AND (a.id IS NULL OR a.user_type = 'human')
                AND COALESCE(n.author_id::text, '@' || n.imported_author)
                    IS DISTINCT FROM COALESCE(m.author_id::text, '@' || m.imported_author)
                AND (CASE WHEN n.system THEN n.body IN ('approved', 'requested changes') ELSE n.head_sha IS NOT NULL END)
             UNION
             SELECT m.merged_by, m.id FROM merge_requests m LEFT JOIN users a ON a.id = m.author_id
              WHERE m.project_id = ANY($1) AND m.merged_at >= $2 AND m.merged_by IS DISTINCT FROM m.author_id
                AND (a.id IS NULL OR a.user_type = 'human')
           )
           SELECT u.username AS "username!", u.name AS "name!", count(DISTINCT ev.mr) AS "reviews!"
             FROM ev JOIN users u ON u.id = ev.who
            WHERE u.user_type = 'human'
            GROUP BY u.id ORDER BY 3 DESC, u.username"#,
        projects,
        since
    )
    .fetch_all(db)
    .await?;
    let released = sqlx::query!(
        r#"WITH x AS (
             SELECT EXTRACT(EPOCH FROM r.released_at - m.merged_at)::float8 AS secs,
                    (m.title ~* '^(fix|bugfix|hotfix)(\([^)]*\))?!?:'
                     OR EXISTS (SELECT 1 FROM merge_request_labels ml JOIN labels lb ON lb.id = ml.label_id
                                 WHERE ml.merge_request_id = m.id AND lb.name ~* '(^|::)bug$')) AS fix
               FROM merge_request_releases l
               JOIN merge_requests m ON m.id = l.merge_request_id
               JOIN releases r ON r.id = l.release_id
              WHERE m.project_id = ANY($1) AND r.released_at >= $2 AND r.released_at <= now() AND m.merged_at IS NOT NULL
           )
           SELECT count(*) AS "n!", percentile_cont(0.5) WITHIN GROUP (ORDER BY secs) AS p50,
                  percentile_cont(0.9) WITHIN GROUP (ORDER BY secs) AS p90,
                  count(*) FILTER (WHERE fix) AS "fixes!",
                  percentile_cont(0.5) WITHIN GROUP (ORDER BY secs) FILTER (WHERE fix) AS fix_p50,
                  percentile_cont(0.9) WITHIN GROUP (ORDER BY secs) FILTER (WHERE fix) AS fix_p90
             FROM x"#,
        projects,
        since
    )
    .fetch_one(db)
    .await?;
    // the accounts of the top authors, linked as commit pages link them
    let top_emails: Vec<String> = authors.iter().take(20).map(|a| a.email.clone()).collect();
    let usernames: std::collections::HashMap<String, String> =
        crate::people::usernames_by_email(db, &top_emails).await?.into_iter().collect();
    let since_day = since.date_naive();
    let commit_counts: Vec<i64> = authors.iter().map(|a| a.commits).collect();
    let review_counts: Vec<i64> = reviewers.iter().map(|r| r.reviews).collect();
    Ok(Contributors {
        since,
        // nothing to count (a group without readable projects) is counted too
        counted: projects.is_empty() || state.n > 0,
        truncated: state.truncated,
        commits: commit_counts.iter().sum(),
        authors: authors.len() as i64,
        new_authors: authors.iter().filter(|a| a.first >= since_day).count() as i64,
        returning_authors: authors.iter().filter(|a| a.first < since_day).count() as i64,
        bus_factor: bus_factor(&commit_counts),
        top: authors
            .into_iter()
            .take(20)
            .map(|a| Contributor { username: usernames.get(&a.email).cloned(), name: a.name, commits: a.commits, first_day: a.first })
            .collect(),
        weeks: weeks.into_iter().map(|w| ContributorWeek { week: w.week, active: w.active, new: w.new }).collect(),
        reviews: review_counts.iter().sum(),
        reviewers: reviewers.len() as i64,
        review_bus_factor: bus_factor(&review_counts),
        top_reviewers: reviewers
            .into_iter()
            .take(20)
            .map(|r| ReviewerCount { username: r.username, name: r.name, reviews: r.reviews })
            .collect(),
        merge_to_release: Timing { count: released.n, p50: released.p50, p90: released.p90 },
        fix_to_release: Timing { count: released.fixes, p50: released.fix_p50, p90: released.fix_p90 },
    })
}

/// Of these projects, those whose commits were never counted.
pub async fn never_counted(e: impl PgExecutor<'_>, projects: &[i64]) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        r#"SELECT id AS "id!" FROM unnest($1::bigint[]) id
            WHERE NOT EXISTS (SELECT 1 FROM commit_activity_state s WHERE s.project_id = id)"#,
        projects
    )
    .fetch_all(e)
    .await
}

/// Commit authors of a project's default branch since `since`; none when its commits were never counted.
pub async fn author_count(e: impl PgExecutor<'_>, project_id: i64, since: DateTime<Utc>) -> Result<Option<i64>> {
    let r = sqlx::query!(
        r#"SELECT EXISTS (SELECT 1 FROM commit_activity_state WHERE project_id = $1) AS "counted!",
                  (SELECT count(DISTINCT author_email) FROM commit_activity WHERE project_id = $1 AND day >= $2::timestamptz::date) AS "authors!""#,
        project_id,
        since
    )
    .fetch_one(e)
    .await?;
    Ok(r.counted.then_some(r.authors))
}

#[cfg(test)]
mod tests {
    use super::bus_factor;

    #[test]
    fn bus_factor_is_the_fewest_who_make_half() {
        assert_eq!(bus_factor(&[]), None);
        assert_eq!(bus_factor(&[0, 0]), None);
        assert_eq!(bus_factor(&[10]), Some(1));
        assert_eq!(bus_factor(&[6, 3, 1]), Some(1));
        assert_eq!(bus_factor(&[4, 3, 2, 1]), Some(2));
        assert_eq!(bus_factor(&[1, 1, 1, 1]), Some(2));
    }
}
