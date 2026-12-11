//! The Install card (the Overview): the commands read from a public project's default branch,
//! what the package registries last answered about their names, the packages a Maintainer
//! added, and what they chose to hide or show.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgConnection, PgExecutor};

use crate::Result;

/// The commit a project's commands were read from.
pub struct Read {
    /// Empty: there was no commit to read.
    pub commit_sha: String,
    /// Why nothing was read though there may be commands (too many files, one too large…).
    pub incomplete: Option<String>,
    pub read_at: DateTime<Utc>,
}

pub async fn read(e: impl PgExecutor<'_>, project_id: i64) -> Result<Option<Read>> {
    sqlx::query_as!(Read, "SELECT commit_sha, incomplete, read_at FROM install_reads WHERE project_id = $1", project_id)
        .fetch_optional(e)
        .await
}

/// A command read from a manifest.
pub struct NewLine {
    pub ecosystem: String,
    pub name: String,
    pub usage: String,
}

/// Record what was read at `commit_sha`: its commands replace the project's, in their order,
/// followed by those of the packages a Maintainer added (see [`sync_added`]).
pub async fn record(conn: &mut PgConnection, project_id: i64, commit_sha: &str, incomplete: Option<&str>, lines: &[NewLine]) -> Result<()> {
    lock(conn, project_id).await?;
    sqlx::query!(
        "INSERT INTO install_reads (project_id, commit_sha, incomplete) VALUES ($1, $2, $3)
         ON CONFLICT (project_id) DO UPDATE SET commit_sha = EXCLUDED.commit_sha, incomplete = EXCLUDED.incomplete, read_at = now()",
        project_id,
        commit_sha,
        incomplete
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!("DELETE FROM install_lines WHERE project_id = $1", project_id).execute(&mut *conn).await?;
    let column = |f: fn(&NewLine) -> &String| lines.iter().map(|l| f(l).clone()).collect::<Vec<String>>();
    sqlx::query!(
        "INSERT INTO install_lines (project_id, position, ecosystem, name, usage)
         SELECT $1, l.position::int, l.ecosystem, l.name, l.usage
           FROM UNNEST($2::text[], $3::text[], $4::text[]) WITH ORDINALITY AS l (ecosystem, name, usage, position)",
        project_id,
        &column(|l| &l.ecosystem),
        &column(|l| &l.name),
        &column(|l| &l.usage)
    )
    .execute(&mut *conn)
    .await?;
    sync_added(conn, project_id).await
}

/// Hold the project's card until the transaction ends: its writes number its lines one after
/// the other (a read, a package added or taken back).
async fn lock(conn: &mut PgConnection, project_id: i64) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("install-card:{project_id}"))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The commands of the packages a Maintainer added, after those read: each one no command
/// read already gives, in the order they were added.
pub async fn sync_added(conn: &mut PgConnection, project_id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM install_lines WHERE project_id = $1 AND added", project_id).execute(&mut *conn).await?;
    sqlx::query!(
        "INSERT INTO install_lines (project_id, position, ecosystem, name, usage, added)
         SELECT $1, (SELECT coalesce(max(position), 0) FROM install_lines WHERE project_id = $1)
                    + (row_number() OVER (ORDER BY a.added_at, a.ecosystem, a.name, a.usage))::int,
                a.ecosystem, a.name, a.usage, true
           FROM install_added a
          WHERE a.project_id = $1
            AND NOT EXISTS (SELECT 1 FROM install_lines l
                             WHERE l.project_id = a.project_id AND l.ecosystem = a.ecosystem AND l.name = a.name AND l.usage = a.usage)",
        project_id
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// A package a Maintainer adds to the card.
pub struct NewAdded<'a> {
    pub ecosystem: &'a str,
    pub name: &'a str,
    pub usage: &'a str,
    pub added_by: i64,
}

/// Add a package to the project's card; false: it was already.
pub async fn add(conn: &mut PgConnection, project_id: i64, a: &NewAdded<'_>) -> Result<bool> {
    lock(conn, project_id).await?;
    let added = sqlx::query!(
        "INSERT INTO install_added (project_id, ecosystem, name, usage, added_by) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT DO NOTHING",
        project_id,
        a.ecosystem,
        a.name,
        a.usage,
        a.added_by
    )
    .execute(&mut *conn)
    .await?
    .rows_affected()
        > 0;
    if added {
        sync_added(conn, project_id).await?;
    }
    Ok(added)
}

/// Take back a package a Maintainer added; false: it was not.
pub async fn remove_added(conn: &mut PgConnection, project_id: i64, ecosystem: &str, name: &str, usage: &str) -> Result<bool> {
    lock(conn, project_id).await?;
    let removed = sqlx::query!(
        "DELETE FROM install_added WHERE project_id = $1 AND ecosystem = $2 AND name = $3 AND usage = $4",
        project_id,
        ecosystem,
        name,
        usage
    )
    .execute(&mut *conn)
    .await?
    .rows_affected()
        > 0;
    if removed {
        sync_added(conn, project_id).await?;
    }
    Ok(removed)
}

/// How many packages Maintainers added to the project's card.
pub async fn added_count(e: impl PgExecutor<'_>, project_id: i64) -> Result<i64> {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM install_added WHERE project_id = $1"#, project_id).fetch_one(e).await
}

/// A command of a project, with what its registry last answered about the name (nothing:
/// never asked), and whether a Maintainer hid it.
pub struct Line {
    pub ecosystem: String,
    pub name: String,
    pub usage: String,
    /// The registry has the name; `None`: it never answered.
    pub found: Option<bool>,
    pub version: Option<String>,
    pub urls: Vec<String>,
    pub unusable: Option<Value>,
    pub answered_at: Option<DateTime<Utc>>,
    pub tried_at: Option<DateTime<Utc>>,
    pub failing_since: Option<DateTime<Utc>>,
    /// What a Maintainer chose: shown (their word, verified or not) or hidden; `None`: nothing.
    pub shown: Option<bool>,
    /// A Maintainer added its package, or chose to show it (it may be read from the default
    /// branch too).
    pub added: bool,
    /// Read from the default branch (else only added by hand).
    pub read: bool,
}

/// A project's commands, in their order.
pub async fn lines(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<Line>> {
    sqlx::query_as!(
        Line,
        r#"SELECT l.ecosystem, l.name, l.usage, a.found, a.version, coalesce(a.urls, '{}') AS "urls!", a.unusable,
                  a.answered_at, a.tried_at AS "tried_at?", a.failing_since, v.shown AS "shown?",
                  EXISTS (SELECT 1 FROM install_added d
                           WHERE d.project_id = l.project_id AND d.ecosystem = l.ecosystem AND d.name = l.name AND d.usage = l.usage) AS "added!",
                  NOT l.added AS "read!"
             FROM install_lines l
             LEFT JOIN registry_answers a ON a.ecosystem = l.ecosystem AND a.name = l.name
             LEFT JOIN install_visibility v ON v.project_id = l.project_id AND v.ecosystem = l.ecosystem AND v.name = l.name
            WHERE l.project_id = $1
            ORDER BY l.position"#,
        project_id
    )
    .fetch_all(e)
    .await
}

/// A name to ask a registry about, with the ETag of its last answer and what it said could
/// not be installed (an answer the server can no longer read is asked for whole).
pub struct Stale {
    pub ecosystem: String,
    pub name: String,
    pub etag: Option<String>,
    pub unusable: Option<Value>,
}

/// The names of a project's commands to ask their registry about (one of `ecosystems`): never
/// answered, or answered over a day ago, and not tried in the last hour; those never answered
/// first, then the oldest answers.
pub async fn stale(e: impl PgExecutor<'_>, project_id: i64, ecosystems: &[String]) -> Result<Vec<Stale>> {
    sqlx::query_as!(
        Stale,
        r#"SELECT l.ecosystem AS "ecosystem!", l.name AS "name!", max(a.etag) AS etag, (array_agg(a.unusable))[1] AS unusable
             FROM install_lines l
             LEFT JOIN registry_answers a ON a.ecosystem = l.ecosystem AND a.name = l.name
            WHERE l.project_id = $1 AND l.ecosystem = ANY($2)
              AND (a.name IS NULL
                   OR ((a.answered_at IS NULL OR a.answered_at < now() - interval '1 day') AND a.tried_at < now() - interval '1 hour'))
            GROUP BY l.ecosystem, l.name
            ORDER BY max(a.answered_at) NULLS FIRST, min(l.position)"#,
        project_id,
        ecosystems
    )
    .fetch_all(e)
    .await
}

/// When a registry was last asked (answered or not).
pub async fn last_asked(e: impl PgExecutor<'_>, ecosystem: &str) -> Result<Option<DateTime<Utc>>> {
    sqlx::query_scalar!("SELECT max(tried_at) FROM registry_answers WHERE ecosystem = $1", ecosystem).fetch_one(e).await
}

/// What a registry answered about a name.
pub struct Answer<'a> {
    /// It has the name.
    pub found: bool,
    pub version: Option<&'a str>,
    pub urls: &'a [String],
    pub unusable: Option<Value>,
    pub etag: Option<&'a str>,
}

/// Keep a registry's answer about a name, in place of the last one.
pub async fn answered(e: impl PgExecutor<'_>, ecosystem: &str, name: &str, a: &Answer<'_>) -> Result<()> {
    sqlx::query!(
        "INSERT INTO registry_answers (ecosystem, name, found, version, urls, unusable, etag, answered_at, tried_at, failing_since)
         VALUES ($1, $2, $3, $4, $5, $6, $7, now(), now(), NULL)
         ON CONFLICT (ecosystem, name) DO UPDATE SET found = EXCLUDED.found, version = EXCLUDED.version, urls = EXCLUDED.urls,
             unusable = EXCLUDED.unusable, etag = EXCLUDED.etag, answered_at = now(), tried_at = now(), failing_since = NULL",
        ecosystem,
        name,
        a.found,
        a.version,
        a.urls,
        a.unusable,
        a.etag
    )
    .execute(e)
    .await?;
    Ok(())
}

/// The registry answered as last time (its ETag matched).
pub async fn unchanged(e: impl PgExecutor<'_>, ecosystem: &str, name: &str) -> Result<()> {
    sqlx::query!(
        "UPDATE registry_answers SET answered_at = now(), tried_at = now(), failing_since = NULL WHERE ecosystem = $1 AND name = $2",
        ecosystem,
        name
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Asking failed (no answer, or one that could not be read): the last answer stays, and so
/// does the first failure since.
pub async fn failed(e: impl PgExecutor<'_>, ecosystem: &str, name: &str) -> Result<()> {
    sqlx::query!(
        "INSERT INTO registry_answers (ecosystem, name, tried_at, failing_since) VALUES ($1, $2, now(), now())
         ON CONFLICT (ecosystem, name) DO UPDATE SET tried_at = now(), failing_since = coalesce(registry_answers.failing_since, now())",
        ecosystem,
        name
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Hide a project's command of that package from visitors, or show it (a Maintainer's word,
/// whatever its registry says): whether that changed anything.
pub async fn set_shown(e: impl PgExecutor<'_>, project_id: i64, ecosystem: &str, name: &str, by: i64, shown: bool) -> Result<bool> {
    let done = sqlx::query!(
        "INSERT INTO install_visibility (project_id, ecosystem, name, shown, set_by) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (project_id, ecosystem, name) DO UPDATE SET shown = EXCLUDED.shown, set_by = EXCLUDED.set_by, set_at = now()
          WHERE install_visibility.shown IS DISTINCT FROM EXCLUDED.shown",
        project_id,
        ecosystem,
        name,
        shown,
        by
    )
    .execute(e)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Forget the answers about names no project's command has any more, last asked over a
/// month ago.
pub async fn forget_answers(e: impl PgExecutor<'_>) -> Result<u64> {
    Ok(sqlx::query!(
        "DELETE FROM registry_answers a WHERE a.tried_at < now() - interval '30 days'
            AND NOT EXISTS (SELECT 1 FROM install_lines l WHERE l.ecosystem = a.ecosystem AND l.name = a.name)"
    )
    .execute(e)
    .await?
    .rows_affected())
}
