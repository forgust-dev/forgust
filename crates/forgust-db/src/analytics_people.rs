//! Contributors (FOR-32): who commits and who reviews, from the commit
//! rollup a background job keeps (`commit_activity`) and from merge request
//! reviews; and how long merged work waits for a release.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Datelike, NaiveDate, Utc};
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

/// Someone who committed to the default branch: one per account (its confirmed commit
/// emails), and one per name or email shared, the `.mailmap` applied; or a bot, by its name.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Contributor {
    /// The name in their latest commit.
    pub name: String,
    /// Their account, when one has one of their commit emails confirmed.
    pub username: Option<String>,
    pub commits: i64,
    /// Their first commit on the default branch.
    pub first_day: NaiveDate,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ContributorWeek {
    /// Its Monday.
    pub week: NaiveDate,
    /// Commits that week (bots' left out).
    pub commits: i64,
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
    /// The day of the default branch's first commit; none when the history is longer than the count reads.
    pub first_day: Option<NaiveDate>,
    /// Commits of the period on the default branch (merges and bots' left out).
    pub commits: i64,
    /// People who committed in the period (see `Contributor`).
    pub authors: i64,
    /// Authors whose first commit is in the period.
    pub new_authors: i64,
    /// Authors who had committed before the period too.
    pub returning_authors: i64,
    /// The fewest authors who wrote half of the period's commits.
    pub bus_factor: Option<i64>,
    /// The authors with the most commits in the period, at most 20.
    pub top: Vec<Contributor>,
    /// Each week of the period, from the one it starts in to this one.
    pub weeks: Vec<ContributorWeek>,
    /// Bots that committed in the period (a name or email saying so: dependabot, renovate, `[bot]`…), the most commits first: left out of every number above.
    pub bots: Vec<Contributor>,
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
    let tally = tally(db, projects, since).await?;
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
    let since_day = since.date_naive();
    let authors = tally.people;
    let commit_counts: Vec<i64> = authors.iter().map(|a| a.commits).collect();
    let review_counts: Vec<i64> = reviewers.iter().map(|r| r.reviews).collect();
    Ok(Contributors {
        since,
        // nothing to count (a group without readable projects) is counted too
        counted: projects.is_empty() || state.n > 0,
        truncated: state.truncated,
        first_day: tally.first_day.filter(|_| !state.truncated),
        commits: commit_counts.iter().sum(),
        authors: authors.len() as i64,
        new_authors: authors.iter().filter(|a| a.first_day >= since_day).count() as i64,
        returning_authors: authors.iter().filter(|a| a.first_day < since_day).count() as i64,
        bus_factor: bus_factor(&commit_counts),
        top: authors.into_iter().take(20).collect(),
        weeks: tally.weeks,
        bots: tally.bots,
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

/// People who committed to a project's default branch since `since`, as its Analytics counts
/// them; none when its commits were never counted.
pub async fn author_count(db: &sqlx::PgPool, project_id: i64, since: DateTime<Utc>) -> Result<Option<i64>> {
    let counted =
        sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM commit_activity_state WHERE project_id = $1) AS "counted!""#, project_id)
            .fetch_one(db)
            .await?;
    if !counted {
        return Ok(None);
    }
    Ok(Some(tally(db, &[project_id], since).await?.people.len() as i64))
}

// ------------------------------------------------------------------ people

/// Names and emails of bots, as the Smart View tells them (`forgust_assay`'s people): their
/// commits are left out of the people and of their numbers, and listed apart.
fn is_bot(name: &str, email: &str) -> bool {
    let s = format!("{name} {email}").to_lowercase();
    ["[bot]", "dependabot", "renovate", "github-actions", "gitlab-bot", "forgust-bot"].iter().any(|b| s.contains(b))
}

/// An email that committed to the default branch, all along.
#[derive(Debug, Clone)]
struct Address {
    email: String,
    first: NaiveDate,
    last: NaiveDate,
    /// The name of its latest commit.
    name: String,
    /// Every name it committed under.
    names: Vec<String>,
}

/// Who is behind each address (the `.mailmap` was applied when its commits were counted): the
/// addresses an account confirmed are one person, and so are addresses sharing a name (as the
/// Smart View counts people), unless two accounts would become one. Each address' person, the
/// people numbered from 0 in the order of their first address.
fn people_of(addresses: &[&Address], accounts: &HashMap<String, String>) -> Vec<usize> {
    struct Sets<'a> {
        parent: Vec<usize>,
        account: Vec<Option<&'a str>>,
    }
    impl Sets<'_> {
        fn root(&mut self, mut i: usize) -> usize {
            while self.parent[i] != i {
                self.parent[i] = self.parent[self.parent[i]];
                i = self.parent[i];
            }
            i
        }
        fn join(&mut self, a: usize, b: usize) {
            let (a, b) = (self.root(a), self.root(b));
            let (x, y) = (self.account[a], self.account[b]);
            if a == b || matches!((x, y), (Some(x), Some(y)) if x != y) {
                return;
            }
            self.parent[b] = a;
            self.account[a] = x.or(y);
        }
    }
    let mut sets = Sets {
        parent: (0..addresses.len()).collect(),
        account: addresses.iter().map(|a| accounts.get(&a.email).map(String::as_str)).collect(),
    };
    // one account's addresses first, so that a name never takes an address to another account
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (i, a) in addresses.iter().enumerate() {
        if let Some(u) = accounts.get(&a.email) {
            let first = *seen.entry(format!("@{u}")).or_insert(i);
            sets.join(first, i);
        }
    }
    for (i, a) in addresses.iter().enumerate() {
        for name in &a.names {
            let name = name.trim().to_lowercase();
            if !name.is_empty() {
                let first = *seen.entry(format!("name:{name}")).or_insert(i);
                sets.join(first, i);
            }
        }
    }
    let mut number: HashMap<usize, usize> = HashMap::new();
    (0..addresses.len())
        .map(|i| {
            let root = sets.root(i);
            let next = number.len();
            *number.entry(root).or_insert(next)
        })
        .collect()
}

/// The Monday of a day's week.
fn monday(day: NaiveDate) -> NaiveDate {
    day - chrono::Duration::days(i64::from(day.weekday().num_days_from_monday()))
}

/// The people and bots who committed to these projects' default branches since `since`.
struct Tally {
    /// Those who committed in the period, the most commits first.
    people: Vec<Contributor>,
    weeks: Vec<ContributorWeek>,
    bots: Vec<Contributor>,
    /// The first commit counted, of anyone.
    first_day: Option<NaiveDate>,
}

async fn tally(db: &sqlx::PgPool, projects: &[i64], since: DateTime<Utc>) -> Result<Tally> {
    let addresses: Vec<Address> = sqlx::query!(
        r#"SELECT author_email AS "email!", min(day) AS "first!", max(day) AS "last!",
                  (array_agg(author_name ORDER BY day DESC))[1] AS "name!", array_agg(DISTINCT author_name) AS "names!"
             FROM commit_activity WHERE project_id = ANY($1)
            GROUP BY author_email ORDER BY author_email"#,
        projects
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|r| Address { email: r.email, first: r.first, last: r.last, name: r.name, names: r.names })
    .collect();
    // the period's commits per address and week
    let rows = sqlx::query!(
        r#"SELECT author_email AS "email!", day - (EXTRACT(ISODOW FROM day)::int - 1) AS "week!", sum(commits)::bigint AS "commits!"
             FROM commit_activity WHERE project_id = ANY($1) AND day >= $2::timestamptz::date
            GROUP BY 1, 2"#,
        projects,
        since
    )
    .fetch_all(db)
    .await?;
    let (bots, humans): (Vec<&Address>, Vec<&Address>) = addresses.iter().partition(|a| a.names.iter().any(|n| is_bot(n, &a.email)));
    // their accounts, linked as commit pages link them
    let emails: Vec<String> = humans.iter().map(|a| a.email.clone()).collect();
    let accounts: HashMap<String, String> = crate::people::usernames_by_email(db, &emails).await?.into_iter().collect();
    let person_of = people_of(&humans, &accounts);
    let count = person_of.iter().max().map_or(0, |n| n + 1);
    // each person: their latest name, account and first day
    let mut people: Vec<(Contributor, NaiveDate)> = Vec::with_capacity(count);
    for (a, &p) in humans.iter().zip(&person_of) {
        if p == people.len() {
            let c = Contributor { name: a.name.clone(), username: None, commits: 0, first_day: a.first };
            people.push((c, a.last));
        }
        let (c, last) = &mut people[p];
        if a.last > *last {
            (c.name, *last) = (a.name.clone(), a.last);
        }
        c.first_day = c.first_day.min(a.first);
        c.username = c.username.take().or_else(|| accounts.get(&a.email).cloned());
    }
    let person: HashMap<&str, usize> = humans.iter().zip(&person_of).map(|(a, &p)| (a.email.as_str(), p)).collect();
    let bot_of: HashMap<&str, &Address> = bots.iter().map(|a| (a.email.as_str(), *a)).collect();
    // the weeks, from the one the period starts in to this one (a commit dated later counts in it)
    let first_week = monday(since.date_naive());
    let last_week = monday(Utc::now().date_naive()).max(first_week);
    let mut weeks: Vec<(i64, HashSet<usize>)> = vec![(0, HashSet::new()); ((last_week - first_week).num_days() / 7 + 1) as usize];
    let mut bot_tally: HashMap<String, Contributor> = HashMap::new();
    for r in rows {
        if let Some(&p) = person.get(r.email.as_str()) {
            people[p].0.commits += r.commits;
            let i = (((r.week.max(first_week) - first_week).num_days() / 7) as usize).min(weeks.len() - 1);
            let w = &mut weeks[i];
            w.0 += r.commits;
            w.1.insert(p);
        } else if let Some(a) = bot_of.get(r.email.as_str()) {
            let b = bot_tally.entry(a.name.clone()).or_insert_with(|| Contributor {
                name: a.name.clone(),
                username: None,
                commits: 0,
                first_day: a.first,
            });
            b.commits += r.commits;
            b.first_day = b.first_day.min(a.first);
        }
    }
    let since_day = since.date_naive();
    let weeks = weeks
        .into_iter()
        .enumerate()
        .map(|(i, (commits, active))| {
            let week = first_week + chrono::Duration::weeks(i as i64);
            // active this week and not before: their first commit is this week
            let new = active.iter().filter(|&&p| people[p].0.first_day >= week.max(since_day)).count() as i64;
            ContributorWeek { week, commits, active: active.len() as i64, new }
        })
        .collect();
    let mut people: Vec<Contributor> = people.into_iter().map(|(c, _)| c).filter(|c| c.commits > 0).collect();
    people.sort_by(|a, b| b.commits.cmp(&a.commits).then_with(|| a.name.cmp(&b.name)));
    let mut bots: Vec<Contributor> = bot_tally.into_values().collect();
    bots.sort_by(|a, b| b.commits.cmp(&a.commits).then_with(|| a.name.cmp(&b.name)));
    Ok(Tally { people, weeks, bots, first_day: addresses.iter().map(|a| a.first).min() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_person_per_account_or_name_never_two_accounts_in_one() {
        let day = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        let a = |email: &str, names: &[&str]| Address {
            email: email.into(),
            first: day,
            last: day,
            name: names[0].into(),
            names: names.iter().map(|n| n.to_string()).collect(),
        };
        let addresses = [
            a("ada@home", &["Ada"]),
            // the same name, written otherwise
            a("ada@work", &["ada "]),
            // two people named Alex, each with an account
            a("alex@rita", &["Alex"]),
            a("alex@sam", &["Alex"]),
            // another name, but Rita's account
            a("old@rita", &["R. Smith"]),
            a("lone@x", &["Lone"]),
        ];
        let accounts: HashMap<String, String> =
            [("alex@rita", "rita"), ("alex@sam", "sam"), ("old@rita", "rita")].map(|(e, u)| (e.to_string(), u.to_string())).into();
        let refs: Vec<&Address> = addresses.iter().collect();
        assert_eq!(people_of(&refs, &accounts), [0, 0, 1, 2, 1, 3]);
    }

    #[test]
    fn bots_by_name_or_email() {
        assert!(is_bot("dependabot[bot]", "49699333+dependabot[bot]@users.noreply.github.com"));
        assert!(is_bot("Renovate Bot", "bot@renovateapp.com"));
        assert!(!is_bot("Ada", "ada@example.com"));
    }

    #[test]
    fn weeks_start_on_monday() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        assert_eq!(monday(d(12, 3)), d(11, 30));
        assert_eq!(monday(d(11, 30)), d(11, 30));
        assert_eq!(monday(d(12, 6)), d(11, 30));
    }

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
