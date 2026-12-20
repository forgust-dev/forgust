use serde::{Deserialize, Serialize};
use sqlx::PgExecutor;

use crate::Result;

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct InstanceSettings {
    pub signup_enabled: bool,
    pub allow_personal_projects: bool,
    pub default_branch_name: String,
    /// The MCP server answers.
    pub mcp_enabled: bool,
    /// The MCP server's code mode: scripts an assistant writes, run in a sandbox.
    pub mcp_code_mode: bool,
    /// Calls kept per MCP token, for 7 days: its owner's history of the assistant
    /// ([`MCP_CALLS_KEPT`]).
    pub mcp_calls_kept: i32,
    /// Ask GitHub for new Forgust releases, to tell administrators.
    pub update_check_enabled: bool,
    /// Ask the package registries (crates.io, npm, PyPI) about the packages public projects
    /// publish, for their Install card.
    pub install_card_enabled: bool,
    /// While the instance sends no email and sign-up is closed, the addresses
    /// people add to their account are confirmed at once.
    pub auto_confirm_emails: bool,
    /// Minutes without a request before a browser session ends (0: never;
    /// otherwise 15 to 43,200, 30 days).
    pub session_idle_timeout_minutes: i32,
    /// Hours from sign-in before a browser session ends, however active (1 to
    /// 8,760, a year). Set from the configuration when the server starts (NULL
    /// in the table only before its first start).
    pub session_max_lifetime_hours: i32,
    pub show_version_signed_out: bool,
    /// Sign-in with a password or a passkey (and what goes with a password:
    /// sign-up, reset links, git over HTTP with one). Off: through the
    /// providers alone; a second factor still applies.
    pub local_sign_in: bool,
}

/// Bounds of the session policy (the table checks them too).
pub const SESSION_IDLE_MINUTES: std::ops::RangeInclusive<i32> = 15..=43_200;
pub const SESSION_MAX_HOURS: std::ops::RangeInclusive<i32> = 1..=8_760;
/// Bounds of the calls kept per MCP token (the table checks them too).
pub const MCP_CALLS_KEPT: std::ops::RangeInclusive<i32> = 10..=100_000;

pub async fn get(e: impl PgExecutor<'_>) -> Result<InstanceSettings> {
    sqlx::query_as!(
        InstanceSettings,
        r#"SELECT signup_enabled, allow_personal_projects, default_branch_name, mcp_enabled, mcp_code_mode, mcp_calls_kept, update_check_enabled, install_card_enabled, auto_confirm_emails, session_idle_timeout_minutes, session_max_lifetime_hours AS "session_max_lifetime_hours!", show_version_signed_out, local_sign_in FROM instance_settings"#
    )
    .fetch_one(e)
    .await
}

/// The settings, locked until the transaction ends: saves made of them (a
/// switch left out keeps its value) then go one at a time.
pub async fn get_for_update(e: impl PgExecutor<'_>) -> Result<InstanceSettings> {
    sqlx::query_as!(
        InstanceSettings,
        r#"SELECT signup_enabled, allow_personal_projects, default_branch_name, mcp_enabled, mcp_code_mode, mcp_calls_kept, update_check_enabled, install_card_enabled, auto_confirm_emails, session_idle_timeout_minutes, session_max_lifetime_hours AS "session_max_lifetime_hours!", show_version_signed_out, local_sign_in FROM instance_settings FOR UPDATE"#
    )
    .fetch_one(e)
    .await
}

pub async fn update(e: impl PgExecutor<'_>, s: &InstanceSettings) -> Result<()> {
    sqlx::query!(
        "UPDATE instance_settings SET signup_enabled = $1, allow_personal_projects = $2, default_branch_name = $3, mcp_enabled = $4, mcp_code_mode = $5, update_check_enabled = $6, auto_confirm_emails = $7,
             session_idle_timeout_minutes = $8, session_max_lifetime_hours = $9, install_card_enabled = $10, show_version_signed_out = $11, local_sign_in = $12, mcp_calls_kept = $13, updated_at = now()",
        s.signup_enabled,
        s.allow_personal_projects,
        s.default_branch_name,
        s.mcp_enabled,
        s.mcp_code_mode,
        s.update_check_enabled,
        s.auto_confirm_emails,
        s.session_idle_timeout_minutes,
        s.session_max_lifetime_hours,
        s.install_card_enabled,
        s.show_version_signed_out,
        s.local_sign_in,
        s.mcp_calls_kept
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Whether the registries are asked about public projects' packages (the Install card).
pub async fn install_card_enabled(e: impl PgExecutor<'_>) -> Result<bool> {
    sqlx::query_scalar!("SELECT install_card_enabled FROM instance_settings").fetch_one(e).await
}

/// Whether the MCP server answers.
pub async fn mcp_enabled(e: impl PgExecutor<'_>) -> Result<bool> {
    sqlx::query_scalar!("SELECT mcp_enabled FROM instance_settings").fetch_one(e).await
}

/// Whether people sign in with a password or a passkey (else through the providers alone).
pub async fn local_sign_in(e: impl PgExecutor<'_>) -> Result<bool> {
    sqlx::query_scalar!("SELECT local_sign_in FROM instance_settings").fetch_one(e).await
}

/// Turn password and passkey sign-in on or off (from the command line).
pub async fn set_local_sign_in(e: impl PgExecutor<'_>, on: bool) -> Result<()> {
    sqlx::query!("UPDATE instance_settings SET local_sign_in = $1, updated_at = now()", on).execute(e).await?;
    Ok(())
}

pub async fn show_version_signed_out(e: impl PgExecutor<'_>) -> Result<bool> {
    sqlx::query_scalar!("SELECT show_version_signed_out FROM instance_settings").fetch_one(e).await
}

/// The latest Forgust release found, and its page.
pub struct LatestRelease {
    pub version: String,
    pub url: Option<String>,
}

/// The latest release found, while the release check is on.
pub async fn latest_release(e: impl PgExecutor<'_>) -> Result<Option<LatestRelease>> {
    let row = sqlx::query!("SELECT latest_version, latest_release_url FROM instance_settings WHERE update_check_enabled")
        .fetch_optional(e)
        .await?;
    Ok(row.and_then(|r| Some(LatestRelease { version: r.latest_version?, url: r.latest_release_url })))
}

pub async fn set_latest_release(e: impl PgExecutor<'_>, version: &str, url: Option<&str>) -> Result<()> {
    sqlx::query!("UPDATE instance_settings SET latest_version = $1, latest_release_url = $2", version, url).execute(e).await?;
    Ok(())
}

/// The maximum session lifetime, set once from the configuration's old
/// `security.session_ttl_hours` (clamped) while the administrators have not set it.
pub async fn seed_session_lifetime(e: impl PgExecutor<'_>, hours: i64) -> Result<()> {
    let hours = hours.clamp(i64::from(*SESSION_MAX_HOURS.start()), i64::from(*SESSION_MAX_HOURS.end())) as i32;
    sqlx::query!("UPDATE instance_settings SET session_max_lifetime_hours = $1 WHERE session_max_lifetime_hours IS NULL", hours)
        .execute(e)
        .await?;
    Ok(())
}
