use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgExecutor;

use crate::Result;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct AuditEvent {
    pub id: i64,
    pub created_at: DateTime<Utc>,
    pub principal_kind: String,
    pub principal_id: Option<i64>,
    pub principal_name: Option<String>,
    pub action: String,
    pub target_type: Option<String>,
    pub target_id: Option<i64>,
    /// The target's name today: a username, or a project's or group's path
    /// (None once it is gone). Rows hold ids only, names are looked up.
    pub target_name: Option<String>,
    #[schema(value_type = Object)]
    pub details: serde_json::Value,
    /// The username of `details.user_id` (the other person an event is
    /// about: a member, a lock's owner), while the account exists.
    pub user_name: Option<String>,
    pub ip: Option<String>,
}

pub struct NewEvent<'a> {
    pub principal_kind: &'a str,
    pub principal_id: Option<i64>,
    pub action: &'a str,
    pub target_type: Option<&'a str>,
    pub target_id: Option<i64>,
    pub details: serde_json::Value,
    pub ip: Option<&'a str>,
}

/// Whether this administrator's rights were used for `action` on that target within the last
/// `seconds` (an `admin_bypass` row).
pub async fn bypassed_lately(
    e: impl PgExecutor<'_>,
    admin_id: i64,
    target_type: &str,
    target_id: i64,
    action: &str,
    seconds: i64,
) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT 1 FROM audit_events
             WHERE target_type = $2 AND target_id = $3 AND created_at > now() - make_interval(secs => $5::bigint::float8)
               AND action = 'admin_bypass' AND principal_id = $1 AND details ->> 'action' = $4
           ) AS "found!""#,
        admin_id,
        target_type,
        target_id,
        action,
        seconds
    )
    .fetch_one(e)
    .await
}

pub async fn insert(e: impl PgExecutor<'_>, ev: NewEvent<'_>) -> Result<()> {
    sqlx::query!(
        "INSERT INTO audit_events (principal_kind, principal_id, action, target_type, target_id, details, ip)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
        ev.principal_kind,
        ev.principal_id,
        ev.action,
        ev.target_type,
        ev.target_id,
        ev.details,
        ev.ip
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn list(
    e: impl PgExecutor<'_>,
    target_type: Option<&str>,
    target_id: Option<i64>,
    limit: i64,
    before_id: Option<i64>,
) -> Result<Vec<AuditEvent>> {
    sqlx::query_as!(
        AuditEvent,
        r#"SELECT a.id, a.created_at, a.principal_kind, a.principal_id,
                  CASE WHEN a.principal_kind IN ('user', 'admin', 'bot') THEN u.username END AS principal_name,
                  a.action, a.target_type, a.target_id,
                  CASE WHEN a.target_type = 'user' THEN tu.username ELSE r.path END AS target_name,
                  a.details, du.username AS "user_name?", a.ip
           FROM audit_events a LEFT JOIN users u ON u.id = a.principal_id
           LEFT JOIN users tu ON a.target_type = 'user' AND tu.id = a.target_id
           LEFT JOIN routes r ON r.source_type = a.target_type AND r.source_id = a.target_id
           LEFT JOIN users du ON jsonb_typeof(a.details -> 'user_id') = 'number' AND du.id = (a.details ->> 'user_id')::bigint
           WHERE ($1::text IS NULL OR a.target_type = $1) AND ($2::bigint IS NULL OR a.target_id = $2)
             AND ($4::bigint IS NULL OR a.id < $4)
           ORDER BY a.id DESC LIMIT $3"#,
        target_type,
        target_id,
        limit,
        before_id
    )
    .fetch_all(e)
    .await
}
