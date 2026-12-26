//! The functions a job's functions called by tag, pinned by its runner (those
//! its steps name are pinned in its spec), and what each project uses.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgExecutor;
use sqlx::postgres::{PgTypeInfo, PgValueRef, Postgres};
use sqlx::types::Json;

use crate::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedAction {
    pub reference: String,
    pub digest: String,
    /// A git action's repository; none for a function.
    pub url: Option<String>,
}

/// A pin a runner made while the job ran; the first one stays, and a job
/// keeps at most `max`. Whether it is kept.
pub async fn add(e: impl PgExecutor<'_>, build_id: i64, reference: &str, digest: &str, url: Option<&str>, max: i64) -> Result<bool> {
    let done = sqlx::query!(
        "INSERT INTO ci_build_actions (build_id, reference, digest, url)
         SELECT $1, $2, $3, $4 WHERE (SELECT count(*) FROM ci_build_actions WHERE build_id = $1) < $5
         ON CONFLICT (build_id, reference) DO NOTHING",
        build_id,
        reference,
        digest,
        url,
        max
    )
    .execute(e)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// The pins the runner made while `build_id` ran, in the order it made them.
pub async fn of_build(e: impl PgExecutor<'_>, build_id: i64) -> Result<Vec<PinnedAction>> {
    let rows = sqlx::query_as!(
        PinnedAction,
        "SELECT reference, digest, url FROM ci_build_actions WHERE build_id = $1 ORDER BY created_at, reference",
        build_id
    )
    .fetch_all(e)
    .await?;
    Ok(rows)
}

/// `url` at `sha` was pinned: remember where that commit comes from.
pub async fn repo_pinned(e: impl PgExecutor<'_>, url: &str, sha: &str) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_action_repos (url, sha) VALUES ($1, $2)
         ON CONFLICT (url, sha) DO UPDATE SET last_used_at = now()",
        url,
        sha
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Whether `url` at `sha` was pinned (Some), and whether the server keeps
/// a copy of it.
pub async fn repo(e: impl PgExecutor<'_>, url: &str, sha: &str) -> Result<Option<bool>> {
    let row = sqlx::query_scalar!(r#"SELECT bytes IS NOT NULL AS "fetched!" FROM ci_action_repos WHERE url = $1 AND sha = $2"#, url, sha)
        .fetch_optional(e)
        .await?;
    Ok(row)
}

/// The server's copy of `url` at `sha` is in the blob store, `bytes` large.
pub async fn repo_fetched(e: impl PgExecutor<'_>, url: &str, sha: &str, bytes: i64) -> Result<()> {
    sqlx::query!(
        "INSERT INTO ci_action_repos (url, sha, bytes) VALUES ($1, $2, $3)
         ON CONFLICT (url, sha) DO UPDATE SET bytes = $3, last_used_at = now()",
        url,
        sha,
        bytes
    )
    .execute(e)
    .await?;
    Ok(())
}

/// The server's copy of `url` at `sha` is gone from the blob store.
pub async fn repo_lost(e: impl PgExecutor<'_>, url: &str, sha: &str) -> Result<()> {
    sqlx::query!("UPDATE ci_action_repos SET bytes = NULL WHERE url = $1 AND sha = $2", url, sha).execute(e).await?;
    Ok(())
}

/// A runner downloads the copy of `url` at `sha`.
pub async fn repo_used(e: impl PgExecutor<'_>, url: &str, sha: &str) -> Result<()> {
    sqlx::query!("UPDATE ci_action_repos SET last_used_at = now() WHERE url = $1 AND sha = $2", url, sha).execute(e).await?;
    Ok(())
}

/// The copies to drop so the others take at most `max_bytes`, least
/// recently used first, as (url, sha); their rows forget the copy (the pin
/// stays).
pub async fn evict_repos(e: impl PgExecutor<'_>, max_bytes: i64) -> Result<Vec<(String, String)>> {
    let rows = sqlx::query!(
        r#"WITH sized AS (
             SELECT url, sha, (sum(bytes) OVER (ORDER BY last_used_at DESC, url, sha))::bigint AS running
               FROM ci_action_repos WHERE bytes IS NOT NULL
           )
           UPDATE ci_action_repos r SET bytes = NULL
             FROM sized o
            WHERE r.url = o.url AND r.sha = o.sha AND o.running > $1::bigint
         RETURNING r.url, r.sha"#,
        max_bytes
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.url, r.sha)).collect())
}

/// What a listed reference is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UseKind {
    /// `action.yml`, from a git repository.
    Action,
    /// `docker://`, named by a workflow.
    Image,
    /// An image an action runs.
    ActionImage,
    /// `func.yml`, from a registry.
    Function,
}

impl UseKind {
    pub fn as_str(self) -> &'static str {
        match self {
            UseKind::Action => "action",
            UseKind::Image => "image",
            UseKind::ActionImage => "action_image",
            UseKind::Function => "function",
        }
    }
}

// stored as text: the column's CHECK lists the same values
impl sqlx::Type<Postgres> for UseKind {
    fn type_info() -> PgTypeInfo {
        <&str as sqlx::Type<Postgres>>::type_info()
    }

    fn compatible(ty: &PgTypeInfo) -> bool {
        <&str as sqlx::Type<Postgres>>::compatible(ty)
    }
}

impl<'r> sqlx::Decode<'r, Postgres> for UseKind {
    fn decode(value: PgValueRef<'r>) -> std::result::Result<Self, sqlx::error::BoxDynError> {
        match <&str as sqlx::Decode<Postgres>>::decode(value)? {
            "action" => Ok(UseKind::Action),
            "image" => Ok(UseKind::Image),
            "action_image" => Ok(UseKind::ActionImage),
            "function" => Ok(UseKind::Function),
            other => Err(format!("unknown kind of action {other:?}").into()),
        }
    }
}

/// A reference a pipeline of a project pinned, for [`used`].
#[derive(Debug, Clone)]
pub struct Use {
    pub reference: String,
    pub kind: UseKind,
    pub url: Option<String>,
    pub digest: String,
}

/// How long an action not used any more is still listed.
pub const USES_KEPT_DAYS: i32 = 90;

/// `project_id`'s pipelines use `used`. A row that says so
/// already is written again only when it is an hour old.
pub async fn used(e: impl PgExecutor<'_>, project_id: i64, used: &[Use]) -> Result<()> {
    let references: Vec<&str> = used.iter().map(|u| u.reference.as_str()).collect();
    let kinds: Vec<&str> = used.iter().map(|u| u.kind.as_str()).collect();
    let urls: Vec<Option<&str>> = used.iter().map(|u| u.url.as_deref()).collect();
    let digests: Vec<&str> = used.iter().map(|u| u.digest.as_str()).collect();
    // in one order: two pipelines of the project never wait for each other's rows
    sqlx::query!(
        "INSERT INTO ci_action_uses AS u (project_id, reference, kind, url, digest)
         SELECT DISTINCT ON (n.reference, n.kind) $1::bigint, n.* FROM unnest($2::text[], $3::text[], $4::text[], $5::text[]) AS n (reference, kind, url, digest) ORDER BY n.reference, n.kind
         ON CONFLICT (project_id, reference, kind) DO UPDATE
            SET url = excluded.url, digest = excluded.digest, last_used_at = now()
          WHERE (u.url, u.digest) IS DISTINCT FROM (excluded.url, excluded.digest)
             OR u.last_used_at < now() - interval '1 hour'",
        project_id,
        &references as &[&str],
        &kinds as &[&str],
        &urls as &[Option<&str>],
        &digests as &[&str],
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Drop the uses older than [`USES_KEPT_DAYS`].
pub async fn forget_unused(e: impl PgExecutor<'_>) -> Result<u64> {
    let done = sqlx::query!("DELETE FROM ci_action_uses WHERE last_used_at < now() - make_interval(days => $1)", USES_KEPT_DAYS)
        .execute(e)
        .await?;
    Ok(done.rows_affected())
}

/// An action or a function in use on the instance.
#[derive(Debug, Clone)]
pub struct InUse {
    pub reference: String,
    pub kind: UseKind,
    pub url: Option<String>,
    pub projects: i64,
    pub last_used_at: DateTime<Utc>,
    /// The projects that used it last, at most `max_projects`.
    pub used_by: Json<Vec<UsedBy>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct UsedBy {
    pub id: i64,
    pub full_path: String,
    /// The commit or the image's digest its last pipeline took.
    pub digest: String,
    pub last_used_at: DateTime<Utc>,
}

/// What the instance's pipelines use, in the most projects first. `search`: in
/// the reference, the repository, a commit or digest, or a project's path.
pub async fn in_use(e: impl PgExecutor<'_>, search: &str, max_projects: i64, limit: i64, offset: i64) -> Result<Vec<InUse>> {
    sqlx::query_as!(
        InUse,
        r#"WITH uses AS (
             SELECT u.*, r.path,
                    row_number() OVER (PARTITION BY u.reference, u.kind, u.url ORDER BY u.last_used_at DESC, u.project_id) AS nth
               FROM ci_action_uses u
               JOIN routes r ON r.source_type = 'project' AND r.source_id = u.project_id
           )
           SELECT reference, kind AS "kind: UseKind", url, count(*) AS "projects!", max(last_used_at) AS "last_used_at!",
                  jsonb_agg(jsonb_build_object('id', project_id, 'full_path', path, 'digest', digest, 'last_used_at', last_used_at)
                            ORDER BY nth) FILTER (WHERE nth <= $2) AS "used_by!: Json<Vec<UsedBy>>"
             FROM uses
            GROUP BY reference, kind, url
           HAVING $1 = '' OR strpos(lower(reference), lower($1)) > 0 OR strpos(lower(url), lower($1)) > 0
               OR bool_or(strpos(digest, lower($1)) > 0 OR strpos(lower(path), lower($1)) > 0)
            ORDER BY count(*) DESC, lower(reference), reference, url
            LIMIT $3 OFFSET $4"#,
        search,
        max_projects,
        limit,
        offset
    )
    .fetch_all(e)
    .await
}
