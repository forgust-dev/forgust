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
    /// The day of the default branch's first commit by a person (not a bot, nor dated before 1971);
    /// none when the history is longer than the count reads.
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
    .fetch_one(db);
    let (state, tally, first_day) = futures::try_join!(state, tally(db, projects, since), first_human_day(db, projects))?;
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
        first_day: first_day.filter(|_| !state.truncated),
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

/// A name and email that say bot, as the Smart View tells them (`forgust_assay`'s people, the
/// same rule): `[bot]` anywhere, or one of the bots' words as a whole word (a person at
/// renovatebot.com or named Renovatelli is not one). Decided per name and email, so a person
/// whose address once committed under a bot's name keeps their own commits.
fn is_bot(name: &str, email: &str) -> bool {
    let s = format!("{name} {email}").to_lowercase();
    s.contains("[bot]")
        || s.split(|c: char| !(c.is_alphanumeric() || c == '-'))
            .any(|w| matches!(w, "dependabot" | "renovate" | "renovate-bot" | "github-actions" | "gitlab-bot" | "forgust-bot"))
}

/// Names that many unrelated people commit under (git's defaults, system accounts, imports
/// without an author), lowercased: never a reason to take two addresses for one person.
const GENERIC_NAMES: &[&str] = &[
    "root",
    "admin",
    "administrator",
    "user",
    "unknown",
    "nobody",
    "anonymous",
    "ubuntu",
    "debian",
    "git",
    "you",
    "your name",
    "(no author)",
];

/// An email that committed to the default branch as a person, all along.
#[derive(Debug, Clone)]
struct Address {
    email: String,
    first: NaiveDate,
    last: NaiveDate,
    /// The name of its latest commit.
    name: String,
}

/// Who is behind each address (the `.mailmap` was applied when its commits were counted): the
/// addresses an account confirmed are one person, and so are addresses whose latest name is
/// the same (the Smart View's people too, but it also links an address' older names), unless two accounts would become one or the name
/// is a generic one. Only the latest name: an address never links two names. Each address'
/// person, the people numbered from 0 in the order of their first address.
fn people_of(addresses: &[Address], accounts: &HashMap<String, String>) -> Vec<usize> {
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
        let name = a.name.trim().to_lowercase();
        if !name.is_empty() && !GENERIC_NAMES.contains(&name.as_str()) {
            let first = *seen.entry(format!("name:{name}")).or_insert(i);
            sets.join(first, i);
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
}

async fn tally(db: &sqlx::PgPool, projects: &[i64], since: DateTime<Utc>) -> Result<Tally> {
    // each name and email that committed: those of the period, and those that can be the same
    // people (an account's other addresses, the same name but a generic one), not the history's
    let generic: Vec<String> = GENERIC_NAMES.iter().map(|n| n.to_string()).collect();
    let pairs = sqlx::query!(
        r#"WITH ca AS (
             SELECT author_email AS e, author_name AS n, min(day) AS f, max(day) AS l
               FROM commit_activity WHERE project_id = ANY($1) GROUP BY 1, 2
           ), recent AS (
             SELECT DISTINCT e FROM ca WHERE l >= $2::timestamptz::date
           ), kin AS (
             SELECT e FROM recent
             UNION
             SELECT m.email FROM confirmed_emails c JOIN confirmed_emails m ON m.user_id = c.user_id WHERE c.email IN (SELECT e FROM recent)
           ), names AS (
             SELECT DISTINCT lower(trim(n)) AS n FROM ca JOIN kin USING (e) WHERE lower(trim(n)) <> ALL($3)
           )
           SELECT e AS "email!", n AS "name!", f AS "first!", l AS "last!" FROM ca
            WHERE e IN (SELECT e FROM kin) OR lower(trim(n)) IN (SELECT n FROM names)
            ORDER BY e, l, n"#,
        projects,
        since,
        &generic
    )
    .fetch_all(db);
    // the period's commits per name, email and week
    let rows = sqlx::query!(
        r#"SELECT author_email AS "email!", author_name AS "name!", day - (EXTRACT(ISODOW FROM day)::int - 1) AS "week!",
                  sum(commits)::bigint AS "commits!"
             FROM commit_activity WHERE project_id = ANY($1) AND day >= $2::timestamptz::date
            GROUP BY 1, 2, 3"#,
        projects,
        since
    )
    .fetch_all(db);
    let (pairs, rows) = futures::try_join!(pairs, rows)?;
    // a person's addresses, from the names and emails that are not a bot's (latest last: ORDER BY);
    // the bots by name, their commits counted below
    let mut humans: Vec<Address> = Vec::new();
    let mut bot_pairs: HashSet<(&str, &str)> = HashSet::new();
    let mut bot_tally: HashMap<&str, Contributor> = HashMap::new();
    for r in &pairs {
        if is_bot(&r.name, &r.email) {
            bot_pairs.insert((&r.email, &r.name));
            let b = bot_tally.entry(&r.name).or_insert_with(|| Contributor {
                name: r.name.clone(),
                username: None,
                commits: 0,
                first_day: r.first,
            });
            b.first_day = b.first_day.min(r.first);
            continue;
        }
        match humans.last_mut() {
            Some(a) if a.email == r.email => {
                a.first = a.first.min(r.first);
                (a.last, a.name) = (r.last, r.name.clone());
            }
            _ => humans.push(Address { email: r.email.clone(), first: r.first, last: r.last, name: r.name.clone() }),
        }
    }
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
    // the weeks, from the one the period starts in to this one (a commit dated later counts in it)
    let first_week = monday(since.date_naive());
    let last_week = monday(Utc::now().date_naive()).max(first_week);
    let mut weeks: Vec<(i64, HashSet<usize>)> = vec![(0, HashSet::new()); ((last_week - first_week).num_days() / 7 + 1) as usize];
    for r in &rows {
        if bot_pairs.contains(&(r.email.as_str(), r.name.as_str())) {
            if let Some(b) = bot_tally.get_mut(r.name.as_str()) {
                b.commits += r.commits;
            }
        } else if let Some(&p) = person.get(r.email.as_str()) {
            people[p].0.commits += r.commits;
            let i = (((r.week.max(first_week) - first_week).num_days() / 7) as usize).min(weeks.len() - 1);
            let w = &mut weeks[i];
            w.0 += r.commits;
            w.1.insert(p);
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
    let mut bots: Vec<Contributor> = bot_tally.into_values().filter(|b| b.commits > 0).collect();
    bots.sort_by(|a, b| b.commits.cmp(&a.commits).then_with(|| a.name.cmp(&b.name)));
    Ok(Tally { people, weeks, bots })
}

/// The day of the first commit by a person: not a bot's, nor one dated 1970 or before (an
/// author date of 0, as some imports from other systems give). Each project's first days, from
/// its index.
async fn first_human_day(db: &sqlx::PgPool, projects: &[i64]) -> Result<Option<NaiveDate>> {
    let first = sqlx::query!(
        r#"SELECT f.day AS "day!", f.author_email AS "email!", f.author_name AS "name!"
             FROM unnest($1::bigint[]) p(id),
                  LATERAL (SELECT day, author_email, author_name FROM commit_activity
                            WHERE project_id = p.id AND day >= DATE '1971-01-01' ORDER BY day LIMIT 100) f
            ORDER BY 1"#,
        projects
    )
    .fetch_all(db)
    .await?;
    Ok(first.into_iter().find(|r| !is_bot(&r.name, &r.email)).map(|r| r.day))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(email: &str, name: &str) -> Address {
        let day = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        Address { email: email.into(), first: day, last: day, name: name.into() }
    }

    #[test]
    fn one_person_per_account_or_name_never_two_accounts_in_one() {
        let addresses = [
            addr("ada@home", "Ada"),
            // the same name, written otherwise
            addr("ada@work", "ada "),
            // two people named Alex, each with an account
            addr("alex@rita", "Alex"),
            addr("alex@sam", "Alex"),
            // another name, but Rita's account
            addr("old@rita", "R. Smith"),
            addr("lone@x", "Lone"),
        ];
        let accounts: HashMap<String, String> =
            [("alex@rita", "rita"), ("alex@sam", "sam"), ("old@rita", "rita")].map(|(e, u)| (e.to_string(), u.to_string())).into();
        assert_eq!(people_of(&addresses, &accounts), [0, 0, 1, 2, 1, 3]);
    }

    #[test]
    fn generic_names_never_make_one_person() {
        let addresses = [
            addr("a@x", "Your Name"),
            addr("b@y", "your name"),
            addr("c@z", "root"),
            addr("d@w", "root"),
            addr("e@v", "Ada"),
            addr("f@u", "Ada"),
        ];
        assert_eq!(people_of(&addresses, &HashMap::new()), [0, 1, 2, 3, 4, 4]);
    }

    #[test]
    fn bots_by_name_or_email() {
        assert!(is_bot("dependabot[bot]", "49699333+dependabot[bot]@users.noreply.github.com"));
        assert!(is_bot("Renovate Bot", "bot@renovateapp.com"));
        assert!(is_bot("Renovate Bot", "maintainer@corp.example"));
        assert!(is_bot("github-actions", "41898282+github-actions@users.noreply.github.com"));
        assert!(!is_bot("Ada", "ada@example.com"));
        // a whole word, not a part of one
        assert!(!is_bot("Jane", "jane@renovatebot.com"));
        assert!(!is_bot("Marco Renovatelli", "marco@example.com"));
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
