use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgConnection, PgExecutor};

use crate::Result;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub email: String,
    pub name: String,
    pub user_type: String,
    pub is_admin: bool,
    pub is_external: bool,
    pub state: String,
    pub namespace_id: Option<i64>,
    pub totp_enabled: bool,
    /// The account has security keys (WebAuthn, as its second factor).
    pub security_keys_enabled: bool,
    pub created_at: DateTime<Utc>,
    /// When the current email was confirmed (None: not yet).
    pub email_verified_at: Option<DateTime<Utc>>,
    /// A new address waiting for its confirmation link.
    pub unconfirmed_email: Option<String>,
    /// When the avatar was set (None: no avatar).
    pub avatar_at: Option<DateTime<Utc>>,
}

impl User {
    pub fn is_bot(&self) -> bool {
        self.user_type != "human"
    }
    /// A bot Forgust runs its own features as (built-in Renovate, scanners,
    /// AI review, the Forgust bot): not a project's access-token bot.
    pub fn is_builtin_bot(&self) -> bool {
        matches!(self.user_type.as_str(), "renovate_bot" | "security_bot" | "ai_review_bot" | "smart_view_bot" | "forgust_bot")
    }
    pub fn is_active(&self) -> bool {
        self.state == "active"
    }
    pub fn email_verified(&self) -> bool {
        self.email_verified_at.is_some()
    }
    /// A password alone does not sign in: an authenticator app or a security
    /// key is asked for too. (Passkeys are a sign-in of their own: an account
    /// with one still signs in with just its password.)
    pub fn two_factor(&self) -> bool {
        self.totp_enabled || self.security_keys_enabled
    }
}

pub struct NewUser<'a> {
    pub username: &'a str,
    pub email: &'a str,
    pub name: &'a str,
    pub password_hash: Option<&'a str>,
    pub user_type: &'a str,
    pub bot_source: Option<(&'a str, i64)>,
    pub is_admin: bool,
    /// Created by an administrator or confirmed by an identity provider.
    pub email_verified: bool,
}

pub async fn insert(conn: &mut PgConnection, u: NewUser<'_>) -> Result<User> {
    let (bst, bsi) = match u.bot_source {
        Some((t, i)) => (Some(t), Some(i)),
        None => (None, None),
    };
    sqlx::query_as!(
        User,
        r#"INSERT INTO users (username, email, name, password_hash, user_type, bot_source_type, bot_source_id, is_admin, email_verified_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, CASE WHEN $9 THEN now() END)
           RETURNING id, username, email, name, user_type, is_admin, is_external, state, namespace_id, totp_enabled, security_keys_enabled, created_at,
                  email_verified_at, unconfirmed_email, avatar_at"#,
        u.username,
        u.email,
        u.name,
        u.password_hash,
        u.user_type,
        bst,
        bsi,
        u.is_admin,
        u.email_verified
    )
    .fetch_one(conn)
    .await
}

pub async fn set_namespace(e: impl PgExecutor<'_>, user_id: i64, namespace_id: i64) -> Result<()> {
    sqlx::query!("UPDATE users SET namespace_id = $2 WHERE id = $1", user_id, namespace_id).execute(e).await?;
    Ok(())
}

pub async fn find(e: impl PgExecutor<'_>, id: i64) -> Result<Option<User>> {
    sqlx::query_as!(
        User,
        "SELECT id, username, email, name, user_type, is_admin, is_external, state, namespace_id, totp_enabled, security_keys_enabled, created_at,
                  email_verified_at, unconfirmed_email, avatar_at
         FROM users WHERE id = $1",
        id
    )
    .fetch_optional(e)
    .await
}

/// These users (any order; missing ids are skipped).
pub async fn find_many(e: impl PgExecutor<'_>, ids: &[i64]) -> Result<Vec<User>> {
    sqlx::query_as!(
        User,
        "SELECT id, username, email, name, user_type, is_admin, is_external, state, namespace_id, totp_enabled, security_keys_enabled, created_at,
                  email_verified_at, unconfirmed_email, avatar_at
         FROM users WHERE id = ANY($1)",
        ids
    )
    .fetch_all(e)
    .await
}

/// Who has a picture, with its version (when it was set, in whole seconds, as the `?v=` of
/// its URL), among active accounts.
pub async fn avatar_versions(e: impl PgExecutor<'_>) -> Result<Vec<(String, i64)>> {
    let rows = sqlx::query!(
        r#"SELECT username, floor(extract(epoch FROM avatar_at))::bigint AS "version!" FROM users WHERE avatar_at IS NOT NULL AND state = 'active'"#
    )
    .fetch_all(e)
    .await?;
    Ok(rows.into_iter().map(|r| (r.username, r.version)).collect())
}

pub async fn find_by_username(e: impl PgExecutor<'_>, username: &str) -> Result<Option<User>> {
    sqlx::query_as!(
        User,
        "SELECT id, username, email, name, user_type, is_admin, is_external, state, namespace_id, totp_enabled, security_keys_enabled, created_at,
                  email_verified_at, unconfirmed_email, avatar_at
         FROM users WHERE lower(username) = lower($1)",
        username
    )
    .fetch_optional(e)
    .await
}

pub async fn find_by_email(e: impl PgExecutor<'_>, email: &str) -> Result<Option<User>> {
    sqlx::query_as!(
        User,
        "SELECT id, username, email, name, user_type, is_admin, is_external, state, namespace_id, totp_enabled, security_keys_enabled, created_at,
                  email_verified_at, unconfirmed_email, avatar_at
         FROM users WHERE lower(email) = lower($1)",
        email
    )
    .fetch_optional(e)
    .await
}

/// (user, password hash) for a username or email.
pub async fn credentials(e: impl PgExecutor<'_>, login: &str) -> Result<Option<(i64, Option<String>)>> {
    let r = sqlx::query!(
        "SELECT id, password_hash FROM users
         WHERE (lower(username) = lower($1) OR lower(email) = lower($1)) AND user_type = 'human'",
        login
    )
    .fetch_optional(e)
    .await?;
    Ok(r.map(|r| (r.id, r.password_hash)))
}

pub async fn password_hash(e: impl PgExecutor<'_>, id: i64) -> Result<Option<String>> {
    Ok(sqlx::query_scalar!("SELECT password_hash FROM users WHERE id = $1", id).fetch_optional(e).await?.flatten())
}

pub async fn set_password(e: impl PgExecutor<'_>, id: i64, hash: &str) -> Result<()> {
    sqlx::query!("UPDATE users SET password_hash = $2, updated_at = now() WHERE id = $1", id, hash).execute(e).await?;
    Ok(())
}

pub async fn totp_secret(e: impl PgExecutor<'_>, id: i64) -> Result<Option<String>> {
    Ok(sqlx::query_scalar!("SELECT totp_secret_enc FROM users WHERE id = $1", id).fetch_optional(e).await?.flatten())
}

/// Accept TOTP time step `step` for the account unless it (or a later one)
/// was already used: a code works once.
pub async fn use_totp_step(e: impl PgExecutor<'_>, id: i64, step: i64) -> Result<bool> {
    Ok(sqlx::query!("UPDATE users SET totp_last_step = $2 WHERE id = $1 AND (totp_last_step IS NULL OR totp_last_step < $2)", id, step)
        .execute(e)
        .await?
        .rows_affected()
        == 1)
}

pub async fn set_totp(e: impl PgExecutor<'_>, id: i64, secret_enc: Option<&str>, enabled: bool) -> Result<()> {
    sqlx::query!("UPDATE users SET totp_secret_enc = $2, totp_enabled = $3, updated_at = now() WHERE id = $1", id, secret_enc, enabled)
        .execute(e)
        .await?;
    Ok(())
}

/// Turn the authenticator app off. The recovery codes go with the last second
/// factor (security keys may remain).
pub async fn disable_totp(c: &mut PgConnection, id: i64) -> Result<()> {
    set_totp(&mut *c, id, None, false).await?;
    crate::recovery_codes::delete_unless_needed(c, id).await
}

/// Every second factor and every passkey, with the recovery codes (an
/// administrator's reset, an address that turned out to be someone else's).
pub async fn clear_second_factors(c: &mut PgConnection, id: i64) -> Result<()> {
    disable_totp(c, id).await?;
    crate::webauthn::delete_for_user(c, id).await
}

pub async fn set_admin(e: impl PgExecutor<'_>, id: i64, admin: bool) -> Result<()> {
    sqlx::query!("UPDATE users SET is_admin = $2, updated_at = now() WHERE id = $1", id, admin).execute(e).await?;
    Ok(())
}

pub async fn set_state(e: impl PgExecutor<'_>, id: i64, state: &str) -> Result<()> {
    sqlx::query!("UPDATE users SET state = $2, updated_at = now() WHERE id = $1", id, state).execute(e).await?;
    Ok(())
}

pub async fn update_profile(e: impl PgExecutor<'_>, id: i64, name: &str, email: &str) -> Result<()> {
    sqlx::query!("UPDATE users SET name = $2, email = $3, updated_at = now() WHERE id = $1", id, name, email).execute(e).await?;
    Ok(())
}

/// `match_email` lets the search match email addresses (admins only: otherwise it
/// would reveal which addresses have accounts). The username searched comes first, then
/// those starting with it, then the others by username.
pub async fn list(
    e: impl PgExecutor<'_>,
    search: &str,
    include_bots: bool,
    match_email: bool,
    limit: i64,
    offset: i64,
) -> Result<Vec<User>> {
    sqlx::query_as!(
        User,
        "SELECT id, username, email, name, user_type, is_admin, is_external, state, namespace_id, totp_enabled, security_keys_enabled, created_at,
                  email_verified_at, unconfirmed_email, avatar_at
         FROM users
         WHERE ($1 = '' OR strpos(lower(username), lower($1)) > 0 OR strpos(lower(name), lower($1)) > 0 OR ($5 AND strpos(lower(email), lower($1)) > 0))
           AND ($2 OR user_type = 'human')
         ORDER BY lower(username) = lower($1) DESC, starts_with(lower(username), lower($1)) DESC, username LIMIT $3 OFFSET $4",
        search,
        include_bots,
        limit,
        offset,
        match_email
    )
    .fetch_all(e)
    .await
}

pub async fn count_humans(e: impl PgExecutor<'_>) -> Result<i64> {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM users WHERE user_type = 'human'"#).fetch_one(e).await
}

pub async fn delete(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM users WHERE id = $1", id).execute(e).await?;
    Ok(())
}

/// Every way into the account but its password: access tokens, SSH keys,
/// provider identities, passkeys and the second factor with its recovery codes (for an
/// address that turns out to be someone else's: what they find must not be
/// what whoever registered it set up). The other addresses they added go too:
/// commits made with them are not the account's.
pub async fn forget_credentials(c: &mut PgConnection, user_id: i64) -> Result<()> {
    clear_second_factors(c, user_id).await?;
    sqlx::query!("DELETE FROM user_emails WHERE user_id = $1", user_id).execute(&mut *c).await?;
    crate::tokens::revoke_all_pats(&mut *c, user_id).await?;
    sqlx::query!("DELETE FROM ssh_keys WHERE user_id = $1", user_id).execute(&mut *c).await?;
    sqlx::query!("DELETE FROM identities WHERE user_id = $1", user_id).execute(&mut *c).await?;
    Ok(())
}

pub async fn find_identity(e: impl PgExecutor<'_>, provider: &str, subject: &str) -> Result<Option<i64>> {
    sqlx::query_scalar!("SELECT user_id FROM identities WHERE provider = $1 AND subject = $2", provider, subject).fetch_optional(e).await
}

/// Link a provider identity to an account; false when that identity already
/// belongs to an account (this one or another).
pub async fn add_identity(e: impl PgExecutor<'_>, user_id: i64, provider: &str, subject: &str) -> Result<bool> {
    let r = sqlx::query!(
        "INSERT INTO identities (user_id, provider, subject) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        user_id,
        provider,
        subject
    )
    .execute(e)
    .await?;
    Ok(r.rows_affected() > 0)
}

/// How linking a provider identity to an account went.
pub enum Linked {
    Done,
    /// That identity is this account's already.
    AlreadyYours,
    /// That identity belongs to another account.
    IdentityTaken,
    /// The account has another identity at this provider.
    ProviderTaken,
}

/// Link a provider identity to an account that asks for it (or whose
/// administrator does): one account per identity, one identity per provider
/// and account.
pub async fn link_identity(pool: &sqlx::PgPool, user_id: i64, provider: &str, subject: &str) -> Result<Linked> {
    match find_identity(pool, provider, subject).await? {
        Some(owner) if owner == user_id => return Ok(Linked::AlreadyYours),
        Some(_) => return Ok(Linked::IdentityTaken),
        None => {}
    }
    if identities(pool, user_id).await?.iter().any(|i| i.provider == provider) {
        return Ok(Linked::ProviderTaken);
    }
    // someone else took it meanwhile
    Ok(if add_identity(pool, user_id, provider, subject).await? { Linked::Done } else { Linked::IdentityTaken })
}

/// A provider the account can sign in through, and since when.
pub struct Identity {
    pub provider: String,
    pub created_at: DateTime<Utc>,
}

pub async fn identities(e: impl PgExecutor<'_>, user_id: i64) -> Result<Vec<Identity>> {
    sqlx::query_as!(Identity, "SELECT provider, created_at FROM identities WHERE user_id = $1 ORDER BY created_at", user_id)
        .fetch_all(e)
        .await
}

/// Unlink a provider from an account; how many identities went.
pub async fn remove_identities(e: impl PgExecutor<'_>, user_id: i64, provider: &str) -> Result<u64> {
    Ok(sqlx::query!("DELETE FROM identities WHERE user_id = $1 AND provider = $2", user_id, provider).execute(e).await?.rows_affected())
}

/// Bot users created for a project or namespace access token.
pub async fn bots_for(e: impl PgExecutor<'_>, source_type: &str, source_id: i64) -> Result<Vec<User>> {
    sqlx::query_as!(
        User,
        "SELECT id, username, email, name, user_type, is_admin, is_external, state, namespace_id, totp_enabled, security_keys_enabled, created_at,
                  email_verified_at, unconfirmed_email, avatar_at
         FROM users WHERE bot_source_type = $1 AND bot_source_id = $2 ORDER BY id",
        source_type,
        source_id
    )
    .fetch_all(e)
    .await
}

pub async fn set_email_verified(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("UPDATE users SET email_verified_at = now(), updated_at = now() WHERE id = $1", id).execute(e).await?;
    Ok(())
}

pub async fn set_unconfirmed_email(e: impl PgExecutor<'_>, id: i64, email: Option<&str>) -> Result<()> {
    sqlx::query!("UPDATE users SET unconfirmed_email = $2, updated_at = now() WHERE id = $1", id, email).execute(e).await?;
    Ok(())
}

/// The confirmed address becomes the account's email.
pub async fn confirm_email(e: impl PgExecutor<'_>, id: i64, email: &str) -> Result<()> {
    sqlx::query!(
        "UPDATE users SET email = $2, unconfirmed_email = NULL, email_verified_at = now(), updated_at = now() WHERE id = $1",
        id,
        email
    )
    .execute(e)
    .await?;
    Ok(())
}

/// The account's email changes with nothing proving it is the user's (an
/// instance without email): it is not a confirmed address anymore.
pub async fn set_unproven_email(e: impl PgExecutor<'_>, id: i64, email: &str) -> Result<()> {
    sqlx::query!(
        "UPDATE users SET email = $2, unconfirmed_email = NULL, email_verified_at = NULL, updated_at = now() WHERE id = $1",
        id,
        email
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Users by username or email (case-insensitive), for "forgot password".
pub async fn find_by_login(e: impl PgExecutor<'_>, login: &str) -> Result<Option<User>> {
    sqlx::query_as!(
        User,
        "SELECT id, username, email, name, user_type, is_admin, is_external, state, namespace_id, totp_enabled, security_keys_enabled, created_at,
                  email_verified_at, unconfirmed_email, avatar_at
         FROM users WHERE lower(username) = lower($1) OR lower(email) = lower($1)
         ORDER BY (lower(username) = lower($1)) DESC LIMIT 1",
        login
    )
    .fetch_optional(e)
    .await
}

// ------------------------------------------------------------------ email links

pub struct UserToken {
    pub user_id: i64,
    pub email: Option<String>,
}

pub async fn add_token(
    e: impl PgExecutor<'_>,
    hash: &[u8],
    user_id: i64,
    purpose: &str,
    email: Option<&str>,
    expires_at: DateTime<Utc>,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO user_tokens (token_hash, user_id, purpose, email, expires_at) VALUES ($1, $2, $3, $4, $5)",
        hash,
        user_id,
        purpose,
        email,
        expires_at
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Use a token once: it is deleted, and returned only if unexpired.
pub async fn take_token(e: impl PgExecutor<'_>, hash: &[u8], purpose: &str) -> Result<Option<UserToken>> {
    let row = sqlx::query!(
        r#"DELETE FROM user_tokens WHERE token_hash = $1 AND purpose = $2
           RETURNING user_id, email, expires_at > now() AS "live!""#,
        hash,
        purpose
    )
    .fetch_optional(e)
    .await?;
    Ok(row.filter(|r| r.live).map(|r| UserToken { user_id: r.user_id, email: r.email }))
}

pub async fn delete_tokens(e: impl PgExecutor<'_>, user_id: i64, purpose: &str) -> Result<()> {
    sqlx::query!("DELETE FROM user_tokens WHERE user_id = $1 AND purpose = $2", user_id, purpose).execute(e).await?;
    Ok(())
}

/// Mark the avatar as set now, or removed.
pub async fn set_avatar(e: impl PgExecutor<'_>, id: i64, present: bool) -> Result<()> {
    sqlx::query!("UPDATE users SET avatar_at = CASE WHEN $2 THEN now() END WHERE id = $1", id, present).execute(e).await?;
    Ok(())
}
