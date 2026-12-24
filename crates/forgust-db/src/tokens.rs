//! Personal/bot access tokens, deploy tokens, CI job tokens, LFS SSH tokens
//! (ADR-0015). Only hashes are stored.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgExecutor;

use crate::Result;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct AccessToken {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    /// The secret's first characters (`fgpat-` and 8 more), to tell tokens
    /// apart; None for tokens made before it was kept.
    pub token_prefix: Option<String>,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    /// Whether `expires_at` has passed, by the server's clock (not the browser's).
    pub expired: bool,
    /// In token lists, whether an unused, unexpired OAuth refresh token is associated with this unrevoked token.
    pub has_unexpired_refresh_token: bool,
    pub revoked: bool,
    pub revoked_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    /// When an MCP client last used it.
    pub mcp_used_at: Option<DateTime<Utc>>,
    /// When it moved to the archive of its owner's list.
    pub archived_at: Option<DateTime<Utc>>,
    /// When it moves there: [`REVOKED_ARCHIVE_DAYS`] after revocation or
    /// [`EXPIRED_ARCHIVE_DAYS`] after expiry, whichever is first. None once
    /// archived, and for a live token without an expiry date.
    pub archives_at: Option<DateTime<Utc>>,
    /// Until when the secret before the last rotation still works (project and
    /// group access tokens only).
    pub previous_expires_at: Option<DateTime<Utc>>,
    /// When the secret it has now was last used; `last_used_at` counts the one before the last rotation
    /// too. None until then, and for a use from before Forgust noted it.
    pub secret_used_at: Option<DateTime<Utc>>,
}

/// Days a revoked personal access token stays among the inactive ones before
/// it moves to the archive (the web's hint says so).
pub const REVOKED_ARCHIVE_DAYS: i32 = 7;
/// Days an expired personal access token stays among the inactive ones before
/// it moves to the archive (the web's hint says so).
pub const EXPIRED_ARCHIVE_DAYS: i32 = 45;

pub async fn create_pat(
    e: impl PgExecutor<'_>,
    user_id: i64,
    name: &str,
    hash: &[u8],
    token_prefix: &str,
    scopes: &[String],
    expires_at: Option<DateTime<Utc>>,
) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO personal_access_tokens (user_id, name, token_hash, token_prefix, scopes, expires_at) VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
        user_id,
        name,
        hash,
        token_prefix,
        scopes,
        expires_at
    )
    .fetch_one(e)
    .await
}

/// A token and its owner, in one round trip (every token request): revoked
/// and expired ones too (`revoked`, `expired`), for the 401 to say why.
pub async fn find_pat_with_user(e: impl PgExecutor<'_>, hash: &[u8]) -> Result<Option<(AccessToken, crate::users::User)>> {
    let r = sqlx::query!(
        r#"SELECT t.id AS tid, t.user_id, t.name AS token_name, t.token_prefix, t.scopes, t.expires_at, t.revoked, t.revoked_at, t.last_used_at, t.created_at AS token_created_at, t.previous_expires_at,
                  t.secret_used_at, t.mcp_used_at, coalesce(t.expires_at <= now(), false) AS "expired!", u.id, u.username, u.email, u.name, u.user_type, u.is_admin, u.is_external, u.state, u.namespace_id,
                  u.totp_enabled, u.security_keys_enabled, u.created_at, u.email_verified_at, u.unconfirmed_email, u.avatar_at
             FROM personal_access_tokens t JOIN users u ON u.id = t.user_id
            WHERE t.token_hash = $1 OR (t.previous_token_hash = $1 AND t.previous_expires_at > now())"#,
        hash
    )
    .fetch_optional(e)
    .await?;
    Ok(r.map(|r| {
        (
            AccessToken {
                id: r.tid,
                user_id: r.user_id,
                name: r.token_name,
                token_prefix: r.token_prefix,
                scopes: r.scopes,
                expires_at: r.expires_at,
                expired: r.expired,
                // the owner's list computes these, auth needs none of them
                has_unexpired_refresh_token: false,
                revoked: r.revoked,
                revoked_at: r.revoked_at,
                last_used_at: r.last_used_at,
                created_at: r.token_created_at,
                mcp_used_at: r.mcp_used_at,
                archived_at: None,
                archives_at: None,
                previous_expires_at: r.previous_expires_at,
                secret_used_at: r.secret_used_at,
            },
            crate::users::User {
                id: r.id,
                username: r.username,
                email: r.email,
                name: r.name,
                user_type: r.user_type,
                is_admin: r.is_admin,
                is_external: r.is_external,
                state: r.state,
                namespace_id: r.namespace_id,
                totp_enabled: r.totp_enabled,
                security_keys_enabled: r.security_keys_enabled,
                created_at: r.created_at,
                email_verified_at: r.email_verified_at,
                unconfirmed_email: r.unconfirmed_email,
                avatar_at: r.avatar_at,
            },
        )
    }))
}

/// The token (by hash) called the MCP server: noted at most once a minute.
/// Returns its id.
pub async fn mark_used_by_mcp(e: impl PgExecutor<'_>, hash: &[u8]) -> Result<Option<i64>> {
    sqlx::query_scalar!(
        r#"WITH t AS (SELECT id FROM personal_access_tokens
                      WHERE token_hash = $1 OR (previous_token_hash = $1 AND previous_expires_at > now())),
                _u AS (UPDATE personal_access_tokens p SET mcp_used_at = now() FROM t
                        WHERE p.id = t.id AND (p.mcp_used_at IS NULL OR p.mcp_used_at < now() - interval '1 minute'))
           SELECT id AS "id!" FROM t"#,
        hash
    )
    .fetch_optional(e)
    .await
}

/// OAuth refresh: the same token gets a new secret and expiry, unless
/// its owner revoked it.
pub async fn rotate_pat(
    e: impl PgExecutor<'_>,
    id: i64,
    user_id: i64,
    hash: &[u8],
    token_prefix: &str,
    expires_at: DateTime<Utc>,
) -> Result<bool> {
    let r = sqlx::query!(
        "UPDATE personal_access_tokens SET token_hash = $3, token_prefix = $4, expires_at = $5, secret_used_at = NULL WHERE id = $1 AND user_id = $2 AND NOT revoked",
        id,
        user_id,
        hash,
        token_prefix,
        expires_at
    )
    .execute(e)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Whether a use of a token is to be written: at most once a minute, but the first of its secret at once,
/// whatever the one it replaces does meanwhile ([`touch_pat`] and [`touch_deploy_token`] check which it is).
pub fn unnoted(last_used_at: Option<DateTime<Utc>>, secret_used_at: Option<DateTime<Utc>>) -> bool {
    secret_used_at.is_none() || last_used_at.is_none_or(|at| Utc::now() - at > chrono::Duration::minutes(1))
}

/// A use of the token, by the secret of this hash ([`unnoted`]).
pub async fn touch_pat(e: impl PgExecutor<'_>, id: i64, hash: &[u8]) -> Result<()> {
    sqlx::query!(
        "UPDATE personal_access_tokens
            SET last_used_at = now(), secret_used_at = CASE WHEN token_hash = $2 THEN now() ELSE secret_used_at END
          WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < now() - interval '1 minute' OR (token_hash = $2 AND secret_used_at IS NULL))",
        id,
        hash
    )
    .execute(e)
    .await?;
    Ok(())
}

/// A token deleted from its owner's list, for the audit log.
#[derive(Debug, Clone)]
pub struct DeletedPat {
    pub id: i64,
    pub name: String,
    pub token_prefix: Option<String>,
}

/// Delete a revoked token, or an expired token without an unused, unexpired OAuth refresh token.
/// A refresh marks its token used and stores the next one in one transaction, so until it
/// commits this still sees the token unused and keeps the access token being rotated.
pub async fn delete_inactive_pat(e: impl PgExecutor<'_>, user_id: i64, id: i64) -> Result<Option<DeletedPat>> {
    sqlx::query_as!(
        DeletedPat,
        "DELETE FROM personal_access_tokens t
          WHERE id = $1 AND user_id = $2
            AND (revoked OR (expires_at <= now() AND NOT EXISTS (
                SELECT 1 FROM oauth_refresh_tokens r
                 WHERE r.user_id = t.user_id AND r.access_token_id = t.id AND r.expires_at >= now() AND r.used_at IS NULL
            )))
         RETURNING id, name, token_prefix",
        id,
        user_id
    )
    .fetch_optional(e)
    .await
}

pub async fn list_pats(e: impl PgExecutor<'_>, user_id: i64) -> Result<Vec<AccessToken>> {
    sqlx::query_as!(
        AccessToken,
        r#"SELECT id, user_id, name, token_prefix, scopes, expires_at, revoked, revoked_at, last_used_at, created_at, mcp_used_at, previous_expires_at, secret_used_at,
                  CASE WHEN deadline <= now() THEN deadline END AS archived_at,
                  coalesce(expires_at <= now(), false) AS "expired!",
                  (NOT revoked AND EXISTS (
                      SELECT 1 FROM oauth_refresh_tokens r
                       WHERE r.user_id = t.user_id AND r.access_token_id = t.id AND r.expires_at >= now() AND r.used_at IS NULL
                  )) AS "has_unexpired_refresh_token!",
                  CASE WHEN deadline > now() THEN deadline END AS archives_at
             FROM personal_access_tokens t
             CROSS JOIN LATERAL (
                 SELECT least(revoked_at + make_interval(days => $2), expires_at + make_interval(days => $3)) AS deadline
             ) archive
            WHERE user_id = $1 ORDER BY created_at DESC"#,
        user_id,
        REVOKED_ARCHIVE_DAYS,
        EXPIRED_ARCHIVE_DAYS
    )
    .fetch_all(e)
    .await
}

/// Give a bot's live token a new secret; the one before works until `keep_until`
/// (or the token's old expiry, whichever is first; none: it stops now). One before that
/// stops. False: no such live token.
pub async fn replace_pat_secret(
    e: impl PgExecutor<'_>,
    id: i64,
    hash: &[u8],
    token_prefix: &str,
    expires_at: Option<DateTime<Utc>>,
    keep_until: Option<DateTime<Utc>>,
) -> Result<bool> {
    let r = sqlx::query!(
        "UPDATE personal_access_tokens
            SET previous_token_hash = CASE WHEN $5::timestamptz IS NOT NULL THEN token_hash END,
                previous_expires_at = CASE WHEN $5::timestamptz IS NOT NULL THEN least($5, expires_at) END,
                token_hash = $2, token_prefix = $3, expires_at = $4, expiry_warned_at = NULL, secret_used_at = NULL
          WHERE id = $1 AND NOT revoked AND (expires_at IS NULL OR expires_at > now())",
        id,
        hash,
        token_prefix,
        expires_at,
        keep_until
    )
    .execute(e)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Revoke every live personal access token of a user; how many were live.
pub async fn revoke_all_pats(e: impl PgExecutor<'_>, user_id: i64) -> Result<u64> {
    Ok(sqlx::query!("UPDATE personal_access_tokens SET revoked = true, revoked_at = now() WHERE user_id = $1 AND NOT revoked", user_id)
        .execute(e)
        .await?
        .rows_affected())
}

/// Revoke a user's token; its name and prefix, None: no such token.
pub async fn revoke_pat(e: impl PgExecutor<'_>, user_id: i64, id: i64) -> Result<Option<(String, Option<String>)>> {
    Ok(sqlx::query!(
        "UPDATE personal_access_tokens SET revoked = true, revoked_at = coalesce(revoked_at, now()) WHERE id = $1 AND user_id = $2
         RETURNING name, token_prefix",
        id,
        user_id
    )
    .fetch_optional(e)
    .await?
    .map(|r| (r.name, r.token_prefix)))
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct DeployToken {
    pub id: i64,
    pub name: String,
    pub username: String,
    pub project_id: Option<i64>,
    pub namespace_id: Option<i64>,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    /// Whether `expires_at` has passed, by the server's clock.
    pub expired: bool,
    pub revoked: bool,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    /// The secret's first characters; None for tokens made before it was kept.
    pub token_prefix: Option<String>,
    /// Until when the secret before the last rotation still works.
    pub previous_expires_at: Option<DateTime<Utc>>,
    /// When the secret it has now was last used; `last_used_at` counts the one before the last rotation
    /// too. None until then, and for a use from before Forgust noted it.
    pub secret_used_at: Option<DateTime<Utc>>,
}

#[expect(clippy::too_many_arguments)]
pub async fn create_deploy_token(
    e: impl PgExecutor<'_>,
    name: &str,
    username: &str,
    hash: &[u8],
    token_prefix: &str,
    project_id: Option<i64>,
    namespace_id: Option<i64>,
    scopes: &[String],
    expires_at: Option<DateTime<Utc>>,
    created_by: Option<i64>,
) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO deploy_tokens (name, username, token_hash, token_prefix, project_id, namespace_id, scopes, expires_at, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
        name,
        username,
        hash,
        token_prefix,
        project_id,
        namespace_id,
        scopes,
        expires_at,
        created_by
    )
    .fetch_one(e)
    .await
}

pub async fn find_deploy_token(e: impl PgExecutor<'_>, hash: &[u8]) -> Result<Option<DeployToken>> {
    sqlx::query_as!(
        DeployToken,
        r#"SELECT id, name, username, project_id, namespace_id, scopes, expires_at, coalesce(expires_at <= now(), false) AS "expired!",
                  revoked, created_at, last_used_at, token_prefix, previous_expires_at, secret_used_at FROM deploy_tokens
         WHERE (token_hash = $1 OR (previous_token_hash = $1 AND previous_expires_at > now()))
           AND NOT revoked AND (expires_at IS NULL OR expires_at > now())"#,
        hash
    )
    .fetch_optional(e)
    .await
}

pub async fn list_deploy_tokens(e: impl PgExecutor<'_>, project_id: Option<i64>, namespace_id: Option<i64>) -> Result<Vec<DeployToken>> {
    sqlx::query_as!(
        DeployToken,
        r#"SELECT id, name, username, project_id, namespace_id, scopes, expires_at, coalesce(expires_at <= now(), false) AS "expired!",
                  revoked, created_at, last_used_at, token_prefix, previous_expires_at, secret_used_at FROM deploy_tokens
         WHERE project_id IS NOT DISTINCT FROM $1 AND namespace_id IS NOT DISTINCT FROM $2 ORDER BY created_at DESC"#,
        project_id,
        namespace_id
    )
    .fetch_all(e)
    .await
}

/// A use of the token, as [`touch_pat`].
pub async fn touch_deploy_token(e: impl PgExecutor<'_>, id: i64, hash: &[u8]) -> Result<()> {
    sqlx::query!(
        "UPDATE deploy_tokens
            SET last_used_at = now(), secret_used_at = CASE WHEN token_hash = $2 THEN now() ELSE secret_used_at END
          WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < now() - interval '1 minute' OR (token_hash = $2 AND secret_used_at IS NULL))",
        id,
        hash
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Give a live deploy token a new secret, as [`replace_pat_secret`]; its name
/// and username, None: no such live token.
#[expect(clippy::too_many_arguments)]
pub async fn replace_deploy_token_secret(
    e: impl PgExecutor<'_>,
    id: i64,
    project_id: Option<i64>,
    namespace_id: Option<i64>,
    hash: &[u8],
    token_prefix: &str,
    expires_at: Option<DateTime<Utc>>,
    keep_until: Option<DateTime<Utc>>,
) -> Result<Option<(String, String)>> {
    Ok(sqlx::query!(
        "UPDATE deploy_tokens
            SET previous_token_hash = CASE WHEN $7::timestamptz IS NOT NULL THEN token_hash END,
                previous_expires_at = CASE WHEN $7::timestamptz IS NOT NULL THEN least($7, expires_at) END,
                token_hash = $4, token_prefix = $5, expires_at = $6, expiry_warned_at = NULL, secret_used_at = NULL
          WHERE id = $1 AND project_id IS NOT DISTINCT FROM $2 AND namespace_id IS NOT DISTINCT FROM $3
            AND NOT revoked AND (expires_at IS NULL OR expires_at > now())
         RETURNING name, username",
        id,
        project_id,
        namespace_id,
        hash,
        token_prefix,
        expires_at,
        keep_until
    )
    .fetch_optional(e)
    .await?
    .map(|r| (r.name, r.username)))
}

/// A machine's access about to expire.
#[derive(Debug, Clone)]
pub struct Expiring {
    pub name: String,
    pub project_id: Option<i64>,
    pub namespace_id: Option<i64>,
    pub expires_at: DateTime<Utc>,
    pub created_by: Option<i64>,
}

/// The deploy tokens and keys and the access tokens that expire within `days`,
/// each returned once (until it is rotated). One made today is left for
/// tomorrow: who made it for a few hours knows.
pub async fn take_expiring(e: impl PgExecutor<'_>, days: i32) -> Result<Vec<Expiring>> {
    sqlx::query_as!(
        Expiring,
        r#"WITH dt AS (
               UPDATE deploy_tokens SET expiry_warned_at = now()
                WHERE NOT revoked AND expiry_warned_at IS NULL AND expires_at > now() AND expires_at <= now() + make_interval(days => $1)
                  AND created_at < now() - interval '1 day'
               RETURNING name, project_id, namespace_id, expires_at, created_by),
           dk AS (
               UPDATE deploy_keys_projects l SET expiry_warned_at = now() FROM ssh_keys k
                WHERE k.id = l.deploy_key_id AND l.expiry_warned_at IS NULL AND l.expires_at > now()
                  AND l.expires_at <= now() + make_interval(days => $1) AND l.created_at < now() - interval '1 day'
               RETURNING k.title AS name, l.project_id, NULL::bigint AS namespace_id, l.expires_at, l.created_by),
           at AS (
               UPDATE personal_access_tokens t SET expiry_warned_at = now() FROM users u
                WHERE u.id = t.user_id AND u.user_type IN ('project_bot', 'group_bot') AND u.state = 'active'
                  AND NOT t.revoked AND t.expiry_warned_at IS NULL AND t.expires_at > now()
                  AND t.expires_at <= now() + make_interval(days => $1) AND t.created_at < now() - interval '1 day'
               RETURNING t.name, t.expires_at, u.id AS bot_id, u.bot_source_type, u.bot_source_id)
           SELECT name AS "name!", project_id, namespace_id, expires_at AS "expires_at!", created_by FROM dt
           UNION ALL SELECT name, project_id, namespace_id, expires_at, created_by FROM dk
           UNION ALL SELECT at.name, CASE WHEN bot_source_type = 'project' THEN bot_source_id END,
                            CASE WHEN bot_source_type = 'namespace' THEN bot_source_id END, at.expires_at, m.created_by
                       FROM at LEFT JOIN members m ON m.user_id = at.bot_id AND m.source_type = at.bot_source_type AND m.source_id = at.bot_source_id"#,
        days
    )
    .fetch_all(e)
    .await
}

/// Who hears about a machine's access: the person who gave it while they still
/// manage the project (Maintainers) or group (Owners), else everyone who does.
pub async fn answerable(e: impl PgExecutor<'_>, x: &Expiring) -> Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"WITH managers AS (
               SELECT u.id, u.email FROM users u
                WHERE u.user_type = 'human' AND u.state = 'active' AND (
                    EXISTS (SELECT 1 FROM project_authorizations a WHERE a.user_id = u.id AND a.project_id = $1 AND a.access_level >= 40)
                    OR EXISTS (SELECT 1 FROM namespace_authorizations a WHERE a.user_id = u.id AND a.namespace_id = $2 AND a.access_level >= 50)))
           SELECT email AS "email!" FROM managers
            WHERE id = $3 OR NOT EXISTS (SELECT 1 FROM managers WHERE id = $3) ORDER BY id LIMIT 50"#,
        x.project_id,
        x.namespace_id,
        x.created_by
    )
    .fetch_all(e)
    .await
}

pub async fn revoke_deploy_token(e: impl PgExecutor<'_>, id: i64, project_id: Option<i64>, namespace_id: Option<i64>) -> Result<bool> {
    Ok(sqlx::query!(
        "UPDATE deploy_tokens SET revoked = true WHERE id = $1 AND project_id IS NOT DISTINCT FROM $2 AND namespace_id IS NOT DISTINCT FROM $3",
        id,
        project_id,
        namespace_id
    )
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

pub struct JobToken {
    pub id: i64,
    pub project_id: i64,
    pub user_id: i64,
    /// Whether the job's pipeline is protected.
    pub protected: bool,
}

pub async fn create_job_token(
    e: impl PgExecutor<'_>,
    hash: &[u8],
    project_id: i64,
    user_id: i64,
    expires_at: DateTime<Utc>,
) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO ci_job_tokens (token_hash, project_id, user_id, expires_at) VALUES ($1, $2, $3, $4) RETURNING id",
        hash,
        project_id,
        user_id,
        expires_at
    )
    .fetch_one(e)
    .await
}

/// A live CI job token and the job's user, in one round trip.
pub async fn find_job_token(e: impl PgExecutor<'_>, hash: &[u8]) -> Result<Option<(JobToken, crate::users::User)>> {
    let r = sqlx::query!(
        r#"SELECT t.id AS tid, t.project_id, t.user_id,
                  EXISTS (SELECT 1 FROM ci_builds b JOIN ci_pipelines p ON p.id = b.pipeline_id
                           WHERE b.id = t.build_id AND p.protected) AS "protected!",
                  u.id, u.username, u.email, u.name, u.user_type, u.is_admin, u.is_external, u.state,
                  u.namespace_id, u.totp_enabled, u.security_keys_enabled, u.created_at, u.email_verified_at, u.unconfirmed_email, u.avatar_at
             FROM ci_job_tokens t JOIN users u ON u.id = t.user_id
            WHERE t.token_hash = $1 AND t.expires_at > now()"#,
        hash
    )
    .fetch_optional(e)
    .await?;
    Ok(r.map(|r| {
        (
            JobToken { id: r.tid, project_id: r.project_id, user_id: r.user_id, protected: r.protected },
            crate::users::User {
                id: r.id,
                username: r.username,
                email: r.email,
                name: r.name,
                user_type: r.user_type,
                is_admin: r.is_admin,
                is_external: r.is_external,
                state: r.state,
                namespace_id: r.namespace_id,
                totp_enabled: r.totp_enabled,
                security_keys_enabled: r.security_keys_enabled,
                created_at: r.created_at,
                email_verified_at: r.email_verified_at,
                unconfirmed_email: r.unconfirmed_email,
                avatar_at: r.avatar_at,
            },
        )
    }))
}

pub struct LfsSshToken {
    pub project_id: i64,
    pub principal_kind: String,
    pub principal_id: i64,
    pub can_write: bool,
}

pub async fn create_lfs_ssh_token(
    e: impl PgExecutor<'_>,
    hash: &[u8],
    project_id: i64,
    principal_kind: &str,
    principal_id: i64,
    can_write: bool,
    expires_at: DateTime<Utc>,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO lfs_ssh_tokens (token_hash, project_id, principal_kind, principal_id, can_write, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6)",
        hash,
        project_id,
        principal_kind,
        principal_id,
        can_write,
        expires_at
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn find_lfs_ssh_token(e: impl PgExecutor<'_>, hash: &[u8]) -> Result<Option<LfsSshToken>> {
    sqlx::query_as!(
        LfsSshToken,
        "SELECT project_id, principal_kind, principal_id, can_write FROM lfs_ssh_tokens WHERE token_hash = $1 AND expires_at > now()",
        hash
    )
    .fetch_optional(e)
    .await
}
