//! Forgust's data keys, wrapped by the secret storage (ADR-0033), and the re-encryption
//! of what older ones sealed.

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgExecutor, Postgres, QueryBuilder};

use crate::Result;

pub struct DataKey {
    pub version: i32,
    pub wrapped: String,
    pub active: bool,
}

/// A server process not seen for this long is gone.
pub const READER_GONE_SECS: f64 = 120.0;

pub async fn all(e: impl PgExecutor<'_>) -> Result<Vec<DataKey>> {
    sqlx::query_as!(DataKey, r#"SELECT version, wrapped, activated_at IS NOT NULL AS "active!" FROM data_keys ORDER BY version"#)
        .fetch_all(e)
        .await
}

/// The key in use, and the change of it that is going on.
pub struct KeyStatus {
    pub version: i32,
    /// Its text, as the secret storage wrapped it.
    pub wrapped: String,
    pub since: DateTime<Utc>,
    /// A newer key waits for every server process to load it.
    pub loading: bool,
    /// What older keys sealed is being re-encrypted.
    pub resealing: bool,
}

pub async fn status(e: impl PgExecutor<'_>) -> Result<Option<KeyStatus>> {
    sqlx::query_as!(
        KeyStatus,
        r#"SELECT version, wrapped, activated_at AS "since!",
                  EXISTS (SELECT 1 FROM data_keys WHERE activated_at IS NULL) AS "loading!",
                  resealed_at IS NULL AS "resealing!"
           FROM data_keys WHERE activated_at IS NOT NULL ORDER BY version DESC LIMIT 1"#
    )
    .fetch_optional(e)
    .await
}

/// The first key, in use at once; false when there is one already.
pub async fn insert_first(e: impl PgExecutor<'_>, wrapped: &str) -> Result<bool> {
    let n = sqlx::query!(
        "INSERT INTO data_keys (version, wrapped, activated_at, reseal_queued_at, resealed_at)
         VALUES (1, $1, now(), now(), now()) ON CONFLICT DO NOTHING",
        wrapped
    )
    .execute(e)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// The next key, not in use yet; `None` when there is none to follow, or the
/// last rotation is still going on.
pub async fn insert_next(e: impl PgExecutor<'_>, wrapped: &str) -> Result<Option<i32>> {
    sqlx::query_scalar!(
        "INSERT INTO data_keys (version, wrapped)
         SELECT max(version) + 1, $1 FROM data_keys HAVING count(*) > 0 AND bool_and(resealed_at IS NOT NULL)
         ON CONFLICT DO NOTHING
         RETURNING version",
        wrapped
    )
    .fetch_optional(e)
    .await
}

/// This process is running, and knows these keys.
pub async fn seen(e: impl PgExecutor<'_>, process: &str, loaded: i32, sealing: i32) -> Result<()> {
    sqlx::query!(
        "WITH gone AS (DELETE FROM data_key_readers WHERE seen_at < now() - interval '1 day' AND process <> $1)
         INSERT INTO data_key_readers (process, loaded, sealing) VALUES ($1, $2, $3)
         ON CONFLICT (process) DO UPDATE SET loaded = $2, sealing = $3, seen_at = now()",
        process,
        loaded,
        sealing
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Put the keys every running process has loaded in use.
pub async fn activate_loaded(e: impl PgExecutor<'_>) -> Result<Vec<i32>> {
    sqlx::query_scalar!(
        "UPDATE data_keys k SET activated_at = now()
         WHERE k.activated_at IS NULL
           AND EXISTS (SELECT 1 FROM data_key_readers r WHERE r.seen_at > now() - make_interval(secs => $1))
           AND NOT EXISTS (SELECT 1 FROM data_key_readers r
                           WHERE r.seen_at > now() - make_interval(secs => $1) AND r.loaded < k.version)
         RETURNING k.version",
        READER_GONE_SECS
    )
    .fetch_all(e)
    .await
}

/// The key whose re-encryption is due (every running process seals with it),
/// marked as queued: one caller gets it. Due again when its job has not been at
/// work for an hour (it failed for good, or was removed), or no other rotation
/// could ever start.
pub async fn take_reseal(e: impl PgExecutor<'_>) -> Result<Option<i32>> {
    sqlx::query_scalar!(
        "UPDATE data_keys k SET reseal_queued_at = now()
         WHERE k.activated_at IS NOT NULL AND k.resealed_at IS NULL
           AND (k.reseal_queued_at IS NULL OR k.reseal_queued_at < now() - interval '1 hour')
           AND NOT EXISTS (SELECT 1 FROM data_key_readers r
                           WHERE r.seen_at > now() - make_interval(secs => $1) AND r.sealing < k.version)
         RETURNING k.version",
        READER_GONE_SECS
    )
    .fetch_optional(e)
    .await
}

/// The re-encryption is at work.
pub async fn resealing(e: impl PgExecutor<'_>, version: i32) -> Result<()> {
    sqlx::query!("UPDATE data_keys SET reseal_queued_at = now() WHERE version = $1", version).execute(e).await?;
    Ok(())
}

/// The re-encryption is over; false when it was already.
pub async fn resealed(e: impl PgExecutor<'_>, version: i32) -> Result<bool> {
    let q = sqlx::query!("UPDATE data_keys SET resealed_at = now() WHERE version = $1 AND resealed_at IS NULL", version);
    Ok(q.execute(e).await?.rows_affected() > 0)
}

/// Every column holding sealed values: all those named `*_enc` (a test checks it).
pub const SEALED: &[(&str, &str)] = &[
    ("ai_review_instance", "api_key_enc"),
    ("ai_review_instance", "secret_options_enc"),
    ("ci_job_leases", "token_enc"),
    ("ci_pipeline_schedules", "variables_enc"),
    ("ci_pipelines", "variables_enc"),
    ("ci_variables", "value_enc"),
    ("imports", "token_enc"),
    ("instance_keys", "value_enc"),
    ("project_mirrors", "token_enc"),
    ("renovate_host_rules", "password_enc"),
    ("renovate_instance", "github_com_token_enc"),
    ("renovate_instance", "image_pull_password_enc"),
    ("users", "totp_secret_enc"),
    ("webhooks", "secret_enc"),
];

/// Pages of the table, to walk it once without an index on the column.
pub async fn pages(e: impl PgExecutor<'_>, table: &str) -> Result<i64> {
    sqlx::query_scalar!(r#"SELECT pg_relation_size(to_regclass($1)) / current_setting('block_size')::bigint AS "pages!""#, table)
        .fetch_one(e)
        .await
}

/// The values in pages `from..to` that another key than `version` sealed:
/// (row, value).
pub async fn sealed_otherwise(
    e: impl PgExecutor<'_>,
    (table, column): (&'static str, &'static str),
    version: i32,
    from: i64,
    to: i64,
) -> Result<Vec<(String, String)>> {
    let mut q = QueryBuilder::<Postgres>::new("SELECT ctid::text, ");
    q.push(column).push(" FROM ").push(table).push(" WHERE ctid >= ").push_bind(format!("({from},0)")).push("::tid AND ctid < ");
    q.push_bind(format!("({to},0)")).push("::tid AND ").push(column).push(" IS NOT NULL AND NOT starts_with(").push(column).push(", ");
    q.push_bind(format!("v{version}:")).push(")");
    q.build_query_as().fetch_all(e).await
}

/// Replace a value, unless it changed since it was read.
pub async fn replace_sealed(
    e: impl PgExecutor<'_>,
    (table, column): (&'static str, &'static str),
    row: &str,
    old: &str,
    new: &str,
) -> Result<bool> {
    let mut q = QueryBuilder::<Postgres>::new("UPDATE ");
    q.push(table).push(" SET ").push(column).push(" = ").push_bind(new).push(" WHERE ctid = ").push_bind(row);
    q.push("::tid AND ").push(column).push(" = ").push_bind(old);
    Ok(q.build().execute(e).await?.rows_affected() > 0)
}

/// Whether anything sealed is stored: a new first key could not open it.
pub async fn any_sealed(pool: &sqlx::PgPool) -> Result<bool> {
    for (table, column) in SEALED {
        let mut q = QueryBuilder::<Postgres>::new("SELECT EXISTS (SELECT 1 FROM ");
        q.push(*table).push(" WHERE ").push(*column).push(" IS NOT NULL)");
        if q.build_query_scalar::<bool>().fetch_one(pool).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether forgetting a value of the table takes its whole row: it is nothing without it.
pub fn is_the_row(table: &str) -> bool {
    matches!(table, "ci_job_leases" | "ci_variables" | "instance_keys" | "renovate_host_rules")
}

/// What a sealed value is, for whoever has to enter it again. None: nobody does (it is counted).
pub async fn describe(e: impl PgExecutor<'_>, (table, column): (&'static str, &'static str), row: &str) -> Result<Option<String>> {
    let (project, group, what) = match table {
        "ci_variables" => ("t.project_id", "t.group_id", "'CI/CD variable ' || t.key"),
        "webhooks" => ("t.project_id", "t.namespace_id", "'webhook ' || t.url || ' (its secret; it is turned off)'"),
        "project_mirrors" => ("t.project_id", "NULL", "'mirror ' || t.url"),
        "renovate_host_rules" => ("t.project_id", "NULL", "'Renovate registry ' || t.match_host"),
        "ci_pipeline_schedules" => ("t.project_id", "NULL", "'schedule \"' || t.description || '\" (its variables; it is turned off)'"),
        "users" => ("NULL", "NULL", "'@' || t.username || ': two-factor codes, turned off'"),
        "instance_keys" => ("NULL", "NULL", "'Forgust''s own key ' || t.name || ' (made again)'"),
        "ai_review_instance" | "renovate_instance" => (
            "NULL",
            "NULL",
            match column {
                "api_key_enc" => "'AI review''s API key'",
                "secret_options_enc" => "'AI review''s secret options'",
                "github_com_token_enc" => "'Renovate''s github.com token'",
                _ => "'Renovate''s image password'",
            },
        ),
        _ => return Ok(None),
    };
    let mut q = QueryBuilder::<Postgres>::new("SELECT coalesce((SELECT r.path || ': ' FROM routes r WHERE r.source_id = coalesce(");
    q.push(project).push(", ").push(group).push(")::bigint AND r.source_type = CASE WHEN ").push(project);
    q.push(" IS NULL THEN 'namespace' ELSE 'project' END), '') || ").push(what).push(" FROM ").push(table);
    q.push(" t WHERE t.ctid = ").push_bind(row).push("::tid");
    q.build_query_scalar().fetch_optional(e).await
}

/// Take a value away, unless it changed since it was read, with what makes no sense without it: a
/// person's two-factor codes are off, a schedule does not run without its variables, a webhook
/// sends nothing unsigned.
pub async fn forget(c: &mut PgConnection, (table, column): (&'static str, &'static str), row: &str, old: &str) -> Result<()> {
    if table == "users" {
        let id: Option<i64> = sqlx::query_scalar("SELECT id FROM users WHERE ctid = $1::tid AND totp_secret_enc = $2")
            .bind(row)
            .bind(old)
            .fetch_optional(&mut *c)
            .await?;
        return match id {
            Some(id) => crate::users::disable_totp(c, id).await,
            None => Ok(()),
        };
    }
    let mut q = QueryBuilder::<Postgres>::new(if is_the_row(table) { "DELETE FROM " } else { "UPDATE " });
    q.push(table);
    if !is_the_row(table) {
        q.push(" SET ").push(column).push(" = NULL");
        match table {
            "ci_pipeline_schedules" => _ = q.push(", active = false"),
            "webhooks" => _ = q.push(", enabled = false"),
            _ => {}
        }
    }
    q.push(" WHERE ctid = ").push_bind(row).push("::tid AND ").push(column).push(" = ").push_bind(old);
    q.build().execute(c).await?;
    Ok(())
}

/// When a server process last said that it runs: (when, seconds ago).
pub async fn last_seen(e: impl PgExecutor<'_>) -> Result<Option<(DateTime<Utc>, f64)>> {
    let r = sqlx::query!(
        r#"SELECT seen_at, extract(epoch FROM clock_timestamp() - seen_at)::float8 AS "ago!" FROM data_key_readers ORDER BY seen_at DESC LIMIT 1"#
    )
    .fetch_optional(e)
    .await?;
    Ok(r.map(|r| (r.seen_at, r.ago)))
}

/// Make `version`, which sealed every value, the only key: its values lose
/// their prefix, and no key is wrapped any more. A server that starts meanwhile waits.
pub async fn unwrapped(tx: &mut sqlx::PgTransaction<'_>, version: i32) -> Result<()> {
    if version > 1 {
        let prefix = format!("v{version}:");
        for (table, column) in SEALED {
            let mut q = QueryBuilder::<Postgres>::new("UPDATE ");
            q.push(*table).push(" SET ").push(*column).push(" = substr(").push(*column).push(", ");
            q.push_bind(prefix.len() as i32 + 1).push(") WHERE starts_with(").push(*column).push(", ").push_bind(&prefix).push(")");
            q.build().execute(&mut **tx).await?;
        }
    }
    sqlx::query!("DELETE FROM data_keys").execute(&mut **tx).await?;
    sqlx::query!("DELETE FROM data_key_readers").execute(&mut **tx).await?;
    Ok(())
}

/// No server process reads or writes the keys until the transaction ends.
pub async fn lock(tx: &mut sqlx::PgTransaction<'_>) -> Result<()> {
    sqlx::query!("LOCK TABLE data_keys, data_key_readers IN ACCESS EXCLUSIVE MODE").execute(&mut **tx).await?;
    Ok(())
}

/// A sealed setting that can be a reference to the secret storage, and where it is.
pub struct StoredToken {
    /// The project or group; None: the admin area.
    pub path: Option<String>,
    pub what: String,
    pub sealed: String,
    /// It is one whatever it holds (a CI variable's reference has no prefix).
    pub is_reference: bool,
}

pub async fn stored_tokens(e: impl PgExecutor<'_>) -> Result<Vec<StoredToken>> {
    sqlx::query_as!(
        StoredToken,
        r#"SELECT r.path AS "path?", t.what AS "what!", t.sealed AS "sealed!", t.is_reference AS "is_reference!"
           FROM (
               SELECT project_id, group_id AS namespace_id, 'CI/CD variable ' || key AS what, value_enc AS sealed, true AS is_reference
               FROM ci_variables WHERE source = 'reference'
               UNION ALL SELECT project_id, NULL, 'mirror ' || url, token_enc, false FROM project_mirrors
               UNION ALL SELECT project_id, namespace_id, 'webhook ' || url, secret_enc, false FROM webhooks
               UNION ALL SELECT project_id, NULL, 'Renovate registry ' || match_host, password_enc, false FROM renovate_host_rules
               UNION ALL SELECT NULL, NULL, 'Renovate''s github.com token', github_com_token_enc, false FROM renovate_instance
               UNION ALL SELECT NULL, NULL, 'Renovate''s image password', image_pull_password_enc, false FROM renovate_instance
               UNION ALL SELECT NULL, NULL, 'AI review''s API key', api_key_enc, false FROM ai_review_instance
               UNION ALL SELECT NULL, NULL, 'AI review''s secret options', secret_options_enc, false FROM ai_review_instance
           ) t
           LEFT JOIN routes r ON r.source_id = coalesce(t.project_id, t.namespace_id)
                             AND r.source_type = CASE WHEN t.project_id IS NULL THEN 'namespace' ELSE 'project' END
           WHERE t.sealed IS NOT NULL
           ORDER BY r.path NULLS FIRST, t.what"#
    )
    .fetch_all(e)
    .await
}
