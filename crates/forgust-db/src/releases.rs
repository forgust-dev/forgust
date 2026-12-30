//! Releases on tags, their asset links, and project uploads (M7).

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgExecutor;

use crate::Result;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Release {
    pub id: i64,
    pub project_id: i64,
    pub tag_name: String,
    pub name: String,
    pub description: String,
    pub author_id: Option<i64>,
    pub author_username: Option<String>,
    pub author_name: Option<String>,
    pub released_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Its tag and its links can't change.
    pub immutable: bool,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ReleaseLink {
    pub id: i64,
    pub release_id: i64,
    pub name: String,
    pub url: String,
    pub direct_asset_path: Option<String>,
    /// other, runbook, image or package
    pub link_type: String,
    pub created_at: DateTime<Utc>,
}

/// Newest first (by release date).
pub async fn list(e: impl PgExecutor<'_>, project_id: i64, limit: i64, offset: i64) -> Result<Vec<Release>> {
    sqlx::query_as!(
        Release,
        r#"SELECT r.id, r.project_id, r.tag_name, r.name, r.description, r.author_id, u.username AS "author_username?",
                u.name AS "author_name?", r.released_at, r.created_at, r.updated_at,
                EXISTS (SELECT 1 FROM immutable_release_tags k WHERE k.project_id = r.project_id AND k.tag_name = r.tag_name) AS "immutable!"
           FROM releases r LEFT JOIN users u ON u.id = r.author_id
          WHERE r.project_id = $1 ORDER BY r.released_at DESC, r.id DESC LIMIT $2 OFFSET $3"#,
        project_id,
        limit,
        offset
    )
    .fetch_all(e)
    .await
}

/// A release, by what names it.
#[derive(Debug, Clone)]
pub struct Out {
    pub tag_name: String,
    pub name: String,
    pub released_at: DateTime<Utc>,
}

/// The releases that are out, newest first.
pub async fn out(e: impl PgExecutor<'_>, project_id: i64, limit: i64) -> Result<Vec<Out>> {
    sqlx::query_as!(
        Out,
        "SELECT tag_name, name, released_at FROM releases
          WHERE project_id = $1 AND released_at <= now() ORDER BY released_at DESC, id DESC LIMIT $2",
        project_id,
        limit
    )
    .fetch_all(e)
    .await
}

/// The releases right before and right after one in their list, by its date: (older, newer).
pub async fn beside(e: impl PgExecutor<'_>, r: &Release) -> Result<(Option<Out>, Option<Out>)> {
    let rows = sqlx::query!(
        r#"(SELECT tag_name AS "tag_name!", name AS "name!", released_at AS "released_at!", false AS "newer!" FROM releases
             WHERE project_id = $1 AND (released_at, id) < ($2, $3) ORDER BY released_at DESC, id DESC LIMIT 1)
           UNION ALL
           (SELECT tag_name, name, released_at, true FROM releases
             WHERE project_id = $1 AND (released_at, id) > ($2, $3) ORDER BY released_at, id LIMIT 1)"#,
        r.project_id,
        r.released_at,
        r.id
    )
    .fetch_all(e)
    .await?;
    let (mut older, mut newer) = (None, None);
    for r in rows {
        let it = Some(Out { tag_name: r.tag_name, name: r.name, released_at: r.released_at });
        if r.newer { newer = it } else { older = it }
    }
    Ok((older, newer))
}

pub async fn count(e: impl PgExecutor<'_>, project_id: i64) -> Result<i64> {
    Ok(sqlx::query_scalar!("SELECT count(*) FROM releases WHERE project_id = $1", project_id).fetch_one(e).await?.unwrap_or(0))
}

pub async fn find(e: impl PgExecutor<'_>, project_id: i64, tag_name: &str) -> Result<Option<Release>> {
    sqlx::query_as!(
        Release,
        r#"SELECT r.id, r.project_id, r.tag_name, r.name, r.description, r.author_id, u.username AS "author_username?",
                u.name AS "author_name?", r.released_at, r.created_at, r.updated_at,
                EXISTS (SELECT 1 FROM immutable_release_tags k WHERE k.project_id = r.project_id AND k.tag_name = r.tag_name) AS "immutable!"
           FROM releases r LEFT JOIN users u ON u.id = r.author_id
          WHERE r.project_id = $1 AND r.tag_name = $2"#,
        project_id,
        tag_name
    )
    .fetch_optional(e)
    .await
}

/// Releases of these tags (to show them on the tags page).
pub async fn for_tags(e: impl PgExecutor<'_>, project_id: i64, tags: &[String]) -> Result<Vec<Release>> {
    sqlx::query_as!(
        Release,
        r#"SELECT r.id, r.project_id, r.tag_name, r.name, r.description, r.author_id, u.username AS "author_username?",
                u.name AS "author_name?", r.released_at, r.created_at, r.updated_at,
                EXISTS (SELECT 1 FROM immutable_release_tags k WHERE k.project_id = r.project_id AND k.tag_name = r.tag_name) AS "immutable!"
           FROM releases r LEFT JOIN users u ON u.id = r.author_id
          WHERE r.project_id = $1 AND r.tag_name = ANY($2)"#,
        project_id,
        tags
    )
    .fetch_all(e)
    .await
}

pub async fn delete_many(e: impl PgExecutor<'_>, ids: &[i64]) -> Result<()> {
    sqlx::query!("DELETE FROM releases WHERE id = ANY($1)", ids).execute(e).await?;
    Ok(())
}

/// `None` when the tag already has a release, or had an immutable one.
#[allow(clippy::too_many_arguments)]
pub async fn create(
    e: impl PgExecutor<'_>,
    project_id: i64,
    tag_name: &str,
    name: &str,
    description: &str,
    author_id: Option<i64>,
    released_at: Option<DateTime<Utc>>,
    immutable: bool,
) -> Result<Option<i64>> {
    sqlx::query_scalar!(
        r#"WITH made AS (
               INSERT INTO releases (project_id, tag_name, name, description, author_id, released_at)
               SELECT $1, $2, $3, $4, $5, coalesce($6, now())
                WHERE NOT EXISTS (SELECT 1 FROM immutable_release_tags WHERE project_id = $1 AND tag_name = $2)
               ON CONFLICT (project_id, tag_name) DO NOTHING RETURNING id),
           kept AS (INSERT INTO immutable_release_tags (project_id, tag_name) SELECT $1, $2 FROM made WHERE $7)
           SELECT id AS "id!" FROM made"#,
        project_id,
        tag_name,
        name,
        description,
        author_id,
        released_at,
        immutable
    )
    .fetch_optional(e)
    .await
}

pub async fn update(e: impl PgExecutor<'_>, id: i64, name: &str, description: &str, released_at: DateTime<Utc>) -> Result<()> {
    sqlx::query!(
        "UPDATE releases SET name = $2, description = $3, released_at = $4, updated_at = now() WHERE id = $1",
        id,
        name,
        description,
        released_at
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete(e: impl PgExecutor<'_>, id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM releases WHERE id = $1", id).execute(e).await?;
    Ok(())
}

pub async fn links(e: impl PgExecutor<'_>, release_ids: &[i64]) -> Result<Vec<ReleaseLink>> {
    sqlx::query_as!(
        ReleaseLink,
        "SELECT id, release_id, name, url, direct_asset_path, link_type, created_at FROM release_links
          WHERE release_id = ANY($1) ORDER BY release_id, id",
        release_ids
    )
    .fetch_all(e)
    .await
}

pub async fn link_by_path(e: impl PgExecutor<'_>, release_id: i64, path: &str) -> Result<Option<ReleaseLink>> {
    sqlx::query_as!(
        ReleaseLink,
        "SELECT id, release_id, name, url, direct_asset_path, link_type, created_at FROM release_links
          WHERE release_id = $1 AND direct_asset_path = $2",
        release_id,
        path
    )
    .fetch_optional(e)
    .await
}

/// `None` when the name or path is taken in this release.
pub async fn add_link(
    e: impl PgExecutor<'_>,
    release_id: i64,
    name: &str,
    url: &str,
    direct_asset_path: Option<&str>,
    link_type: &str,
) -> Result<Option<ReleaseLink>> {
    sqlx::query_as!(
        ReleaseLink,
        "INSERT INTO release_links (release_id, name, url, direct_asset_path, link_type) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT DO NOTHING
         RETURNING id, release_id, name, url, direct_asset_path, link_type, created_at",
        release_id,
        name,
        url,
        direct_asset_path,
        link_type
    )
    .fetch_optional(e)
    .await
}

pub async fn delete_link(e: impl PgExecutor<'_>, release_id: i64, link_id: i64) -> Result<Option<ReleaseLink>> {
    sqlx::query_as!(
        ReleaseLink,
        "DELETE FROM release_links WHERE release_id = $1 AND id = $2
         RETURNING id, release_id, name, url, direct_asset_path, link_type, created_at",
        release_id,
        link_id
    )
    .fetch_optional(e)
    .await
}

// ---------------------------------------------------------------- immutable releases

/// Whether the releases made in a project from now on are immutable.
pub async fn immutable(e: impl PgExecutor<'_>, project_id: i64) -> Result<bool> {
    Ok(sqlx::query_scalar!("SELECT immutable_releases FROM projects WHERE id = $1", project_id).fetch_optional(e).await?.unwrap_or(false))
}

/// Returns whether it changed. The releases already made stay as they are.
pub async fn set_immutable(e: impl PgExecutor<'_>, project_id: i64, on: bool) -> Result<bool> {
    let done = sqlx::query!("UPDATE projects SET immutable_releases = $2 WHERE id = $1 AND immutable_releases <> $2", project_id, on);
    Ok(done.execute(e).await?.rows_affected() > 0)
}

/// A tag an immutable release has, or had.
#[derive(Debug, Clone)]
pub struct KeptTag {
    pub tag_name: String,
    /// The release is still there.
    pub released: bool,
}

/// Those of `tags` that immutable releases keep.
pub async fn kept_tags(e: impl PgExecutor<'_>, project_id: i64, tags: &[String]) -> Result<Vec<KeptTag>> {
    sqlx::query_as!(
        KeptTag,
        r#"SELECT k.tag_name,
                  EXISTS (SELECT 1 FROM releases r WHERE r.project_id = k.project_id AND r.tag_name = k.tag_name) AS "released!"
             FROM immutable_release_tags k WHERE k.project_id = $1 AND k.tag_name = ANY($2)"#,
        project_id,
        tags
    )
    .fetch_all(e)
    .await
}

// ---------------------------------------------------------------- uploads

#[derive(Debug, Clone, Serialize)]
pub struct Upload {
    pub id: i64,
    pub project_id: i64,
    pub secret: String,
    pub filename: String,
    pub size: i64,
    pub content_type: String,
    pub blob_key: String,
    pub uploaded_by: Option<i64>,
    pub created_at: DateTime<Utc>,
    /// Made from the code (a tag's SBOM): only for those who read it.
    pub requires_code: bool,
}

pub struct NewUpload<'a> {
    pub project_id: i64,
    pub secret: &'a str,
    pub filename: &'a str,
    pub size: i64,
    pub content_type: &'a str,
    pub blob_key: &'a str,
    pub uploaded_by: Option<i64>,
    pub requires_code: bool,
}

pub async fn add_upload(e: impl PgExecutor<'_>, u: NewUpload<'_>) -> Result<Upload> {
    sqlx::query_as!(
        Upload,
        "INSERT INTO uploads (project_id, secret, filename, size, content_type, blob_key, uploaded_by, requires_code)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         RETURNING id, project_id, secret, filename, size, content_type, blob_key, uploaded_by, created_at, requires_code",
        u.project_id,
        u.secret,
        u.filename,
        u.size,
        u.content_type,
        u.blob_key,
        u.uploaded_by,
        u.requires_code
    )
    .fetch_one(e)
    .await
}

pub async fn upload(e: impl PgExecutor<'_>, project_id: i64, secret: &str) -> Result<Option<Upload>> {
    sqlx::query_as!(
        Upload,
        "SELECT id, project_id, secret, filename, size, content_type, blob_key, uploaded_by, created_at, requires_code
           FROM uploads WHERE project_id = $1 AND secret = $2",
        project_id,
        secret
    )
    .fetch_optional(e)
    .await
}

/// The secrets of a project's uploads made from its code (tags' SBOMs).
pub async fn code_upload_secrets(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<String>> {
    sqlx::query_scalar!("SELECT secret FROM uploads WHERE project_id = $1 AND requires_code", project_id).fetch_all(e).await
}

/// The newest entry of the deletion queue (None: nothing to delete).
pub async fn last_blob_deletion(e: impl PgExecutor<'_>) -> Result<Option<i64>> {
    sqlx::query_scalar!("SELECT max(id) FROM blob_deletions").fetch_one(e).await
}

/// Blob keys whose rows were deleted, up to the entry `until`, oldest first, as (id, key). They stay
/// queued until [`forget_blob_deletions`].
pub async fn blob_deletions(e: impl PgExecutor<'_>, until: i64, limit: i64) -> Result<Vec<(i64, String)>> {
    let rows =
        sqlx::query!("SELECT id, blob_key FROM blob_deletions WHERE id <= $1 ORDER BY id LIMIT $2", until, limit).fetch_all(e).await?;
    Ok(rows.into_iter().map(|r| (r.id, r.blob_key)).collect())
}

/// These blobs are gone from the store (or stay on purpose): off the queue.
pub async fn forget_blob_deletions(e: impl PgExecutor<'_>, ids: &[i64]) -> Result<()> {
    sqlx::query!("DELETE FROM blob_deletions WHERE id = ANY($1)", ids).execute(e).await?;
    Ok(())
}

/// These could not be deleted: behind the others, so they hold none back.
pub async fn requeue_blob_deletions(e: impl PgExecutor<'_>, ids: &[i64]) -> Result<()> {
    sqlx::query!("UPDATE blob_deletions SET id = nextval(pg_get_serial_sequence('blob_deletions', 'id')) WHERE id = ANY($1)", ids)
        .execute(e)
        .await?;
    Ok(())
}

/// Uploads by this person in the last hour (any project).
pub async fn recent_uploads_by(e: impl PgExecutor<'_>, user_id: i64) -> Result<i64> {
    Ok(sqlx::query_scalar!("SELECT count(*) FROM uploads WHERE uploaded_by = $1 AND created_at > now() - interval '1 hour'", user_id)
        .fetch_one(e)
        .await?
        .unwrap_or(0))
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct StorageUse {
    pub uploads_bytes: i64,
    pub uploads_count: i64,
    pub artifacts_bytes: i64,
    pub lfs_bytes: i64,
    /// Container images: the distinct blobs its repositories use.
    pub registry_bytes: i64,
    /// Files of its packages.
    pub packages_bytes: i64,
}

/// What a project keeps in the blob store.
pub async fn storage_use(e: impl PgExecutor<'_>, project_id: i64) -> Result<StorageUse> {
    let r = sqlx::query!(
        r#"SELECT (SELECT coalesce(sum(size), 0) FROM uploads WHERE project_id = $1)::bigint AS "uploads_bytes!",
                  (SELECT count(*) FROM uploads WHERE project_id = $1) AS "uploads_count!",
                  (SELECT coalesce(sum(size), 0) FROM ci_job_artifacts WHERE project_id = $1)::bigint AS "artifacts_bytes!",
                  (SELECT coalesce(sum(o.size), 0) FROM lfs_objects_projects lp JOIN lfs_objects o ON o.oid = lp.oid
                    WHERE lp.project_id = $1)::bigint AS "lfs_bytes!",
                  (SELECT coalesce(sum(b.size), 0) FROM registry_blobs b
                    WHERE b.digest IN (SELECT l.digest FROM registry_repository_blobs l
                                         JOIN registry_repositories r ON r.id = l.repository_id WHERE r.project_id = $1))::bigint AS "registry_bytes!",
                  (SELECT coalesce(sum(size), 0) FROM package_files WHERE project_id = $1)::bigint AS "packages_bytes!""#,
        project_id
    )
    .fetch_one(e)
    .await?;
    Ok(StorageUse {
        uploads_bytes: r.uploads_bytes,
        uploads_count: r.uploads_count,
        artifacts_bytes: r.artifacts_bytes,
        lfs_bytes: r.lfs_bytes,
        registry_bytes: r.registry_bytes,
        packages_bytes: r.packages_bytes,
    })
}

/// Put away a project's reminder of what it has not released yet, for a person: until its next
/// release, or for good.
pub async fn hide_reminder(e: impl PgExecutor<'_>, user_id: i64, project_id: i64, for_good: bool) -> Result<()> {
    sqlx::query!(
        "INSERT INTO release_reminders_hidden (user_id, project_id, for_good) VALUES ($1, $2, $3)
         ON CONFLICT (user_id, project_id) DO UPDATE SET for_good = excluded.for_good, hidden_at = now()",
        user_id,
        project_id,
        for_good
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Bring that reminder back.
pub async fn show_reminder(e: impl PgExecutor<'_>, user_id: i64, project_id: i64) -> Result<()> {
    sqlx::query!("DELETE FROM release_reminders_hidden WHERE user_id = $1 AND project_id = $2", user_id, project_id).execute(e).await?;
    Ok(())
}

/// Whether a person put that reminder away, and it still is.
pub async fn reminder_hidden(e: impl PgExecutor<'_>, user_id: i64, project_id: i64) -> Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM release_reminders_hidden h WHERE h.user_id = $1 AND h.project_id = $2
             AND (h.for_good OR NOT EXISTS (SELECT 1 FROM releases r WHERE r.project_id = h.project_id AND r.created_at > h.hidden_at))) AS "hidden!""#,
        user_id,
        project_id
    )
    .fetch_one(e)
    .await
}
