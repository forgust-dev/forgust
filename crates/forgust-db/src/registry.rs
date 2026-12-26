//! Container registry rows (ADR-0022): repositories, blobs linked to them,
//! manifests, tags, uploads in progress and cleanup policies.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgExecutor};

use crate::Result;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Repository {
    pub id: i64,
    pub project_id: i64,
    /// Below the project's path: `""` for the project's own image.
    pub name: String,
    pub created_at: DateTime<Utc>,
}

pub async fn repository(e: impl PgExecutor<'_>, project_id: i64, name: &str) -> Result<Option<Repository>> {
    sqlx::query_as!(
        Repository,
        "SELECT id, project_id, name, created_at FROM registry_repositories WHERE project_id = $1 AND name = $2",
        project_id,
        name
    )
    .fetch_optional(e)
    .await
}

pub async fn repository_by_id(e: impl PgExecutor<'_>, id: i64) -> Result<Option<Repository>> {
    sqlx::query_as!(Repository, "SELECT id, project_id, name, created_at FROM registry_repositories WHERE id = $1", id)
        .fetch_optional(e)
        .await
}

/// The repository, created on first push.
pub async fn ensure_repository(e: impl PgExecutor<'_>, project_id: i64, name: &str) -> Result<Repository> {
    sqlx::query_as!(
        Repository,
        "INSERT INTO registry_repositories (project_id, name) VALUES ($1, $2)
         ON CONFLICT (project_id, name) DO UPDATE SET name = EXCLUDED.name
         RETURNING id, project_id, name, created_at",
        project_id,
        name
    )
    .fetch_one(e)
    .await
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct RepositorySummary {
    pub id: i64,
    pub name: String,
    pub tags_count: i64,
    /// How many of them say a commit's sha (`e37a083f`, `main-e37a083f`); the others are names.
    pub shas_count: i64,
    /// Bytes of the distinct blobs its manifests use.
    pub size: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
    /// The names on the image pushed last under one, the most precise first (`1.3.0`, `1.3`, `latest`), or
    /// the shas of the last one where none has a name; a hundred at most. A chart only where there is no
    /// image, a build cache or a signature where there is neither.
    pub newest_tags: Vec<String>,
    /// Whether they are shas.
    pub newest_is_sha: bool,
    /// What those tags are on.
    pub newest_kind: ManifestKind,
}

/// What a manifest holds: a container image, as long as it is not known to be something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, sqlx::Type, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ManifestKind {
    Image,
    /// A Helm chart.
    Chart,
    /// BuildKit's build cache.
    Cache,
    /// A signature, an SBOM…
    Other,
}

/// `1.3`, `v2`, `2026-12-01`; not a long number (`20261201`), which says less than `1.3.0` beside it.
fn is_version(tag: &str) -> bool {
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    let after = tag.trim_start_matches(|c: char| c.is_ascii_digit());
    after.len() < tag.len() && (after.starts_with(['.', '-', '_', '+']) || (after.is_empty() && tag.len() < 7))
}

/// Orders the names of one image, the one that says most first: versions, the longest of them (`1.3.0`,
/// then `1.3`), then other names, the longest first (`release-candidate`, then `main`), and `latest` last.
fn precision(tag: &str) -> impl Ord + use<> {
    (tag == "latest", !is_version(tag), std::cmp::Reverse(tag.len()), tag.to_string())
}

fn most_precise_first(tags: &mut [String]) {
    tags.sort_by_cached_key(|t| precision(t));
}

/// The project's image repositories by name, or the one of them named by `id`. `charts`: only those that
/// hold Helm charts, told by their charts alone, or only the others, told by the rest.
pub async fn repositories(
    e: impl PgExecutor<'_>,
    project_id: i64,
    id: Option<i64>,
    charts: Option<bool>,
) -> Result<Vec<RepositorySummary>> {
    let mut found = sqlx::query_as!(
        RepositorySummary,
        r#"SELECT r.id, r.name, r.created_at,
                  CASE WHEN $3::bool THEN c.versions WHEN NOT $3 THEN a.tags - c.versions ELSE a.tags END AS "tags_count!",
                  CASE WHEN $3 THEN 0 ELSE a.shas END AS "shas_count!",
                  (SELECT COALESCE(sum(b.size), 0)::bigint FROM registry_blobs b
                    WHERE b.digest IN (SELECT unnest(m.blob_digests) FROM registry_manifests m WHERE m.repository_id = r.id)) AS "size!",
                  n.updated_at AS "updated_at?",
                  ARRAY(SELECT o.name FROM registry_tags o
                         WHERE o.manifest_id = coalesce(named.manifest_id, n.manifest_id) AND (o.sha IS NULL OR named.manifest_id IS NULL)
                         ORDER BY o.updated_at DESC, o.name LIMIT 100) AS "newest_tags!",
                  (n.manifest_id IS NOT NULL AND named.manifest_id IS NULL) AS "newest_is_sha!",
                  coalesce(n.kind, 'image') AS "newest_kind!: ManifestKind"
             FROM registry_repositories r
            CROSS JOIN LATERAL (SELECT count(*) AS tags, count(t.sha) AS shas FROM registry_tags t WHERE t.repository_id = r.id) a
             -- of them, its charts' versions, which are no shas
            CROSS JOIN LATERAL (SELECT count(*) AS versions FROM registry_manifests m JOIN registry_tags t ON t.manifest_id = m.id
                                 WHERE m.repository_id = r.id AND m.kind = 'chart') c
            CROSS JOIN LATERAL (SELECT
                    EXISTS (SELECT 1 FROM registry_manifests m WHERE m.repository_id = r.id AND m.kind = 'chart'
                               AND (EXISTS (SELECT 1 FROM registry_tags t WHERE t.manifest_id = m.id)
                                    OR NOT EXISTS (SELECT 1 FROM registry_tags t WHERE t.repository_id = r.id))) AS charts,
                    -- by its tags, the last first: asked with EXISTS, all the instance's images may be read
                    coalesce((SELECT true FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
                               WHERE t.repository_id = r.id AND coalesce(m.kind, 'image') = 'image'
                               ORDER BY t.updated_at DESC, t.name LIMIT 1), false) AS images) h
             -- the newest image, else the newest chart, else the newest of anything: each a step of the
             -- index, and none looked for where there is none
             LEFT JOIN LATERAL (SELECT * FROM (
                    (SELECT 0 AS rank, t.manifest_id, t.updated_at, m.kind FROM registry_tags t
                       JOIN registry_manifests m ON m.id = t.manifest_id
                      WHERE t.repository_id = r.id AND h.images AND $3 IS NOT TRUE AND coalesce(m.kind, 'image') = 'image'
                      ORDER BY t.updated_at DESC, t.name LIMIT 1)
                    UNION ALL
                    (SELECT 1, t.manifest_id, t.updated_at, m.kind FROM registry_tags t
                       JOIN registry_manifests m ON m.id = t.manifest_id
                      WHERE t.repository_id = r.id AND h.charts AND $3 IS NOT FALSE AND m.kind = 'chart'
                      ORDER BY t.updated_at DESC, t.name LIMIT 1)
                    UNION ALL
                    (SELECT 2, t.manifest_id, t.updated_at, m.kind FROM registry_tags t
                       JOIN registry_manifests m ON m.id = t.manifest_id
                      WHERE t.repository_id = r.id AND $3 IS NOT TRUE AND ($3 IS NULL OR m.kind IS DISTINCT FROM 'chart')
                      ORDER BY t.updated_at DESC, t.name LIMIT 1)
                  ) c ORDER BY rank LIMIT 1) n ON true
             -- of what that one is, the last that has a name: one is pushed at each commit, a release now and then
             LEFT JOIN LATERAL (SELECT t.manifest_id FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
                                 WHERE t.repository_id = r.id AND t.sha IS NULL AND coalesce(m.kind, 'image') = coalesce(n.kind, 'image')
                                 ORDER BY t.updated_at DESC, t.name LIMIT 1) named ON true
            WHERE r.project_id = $1 AND ($2::bigint IS NULL OR r.id = $2)
              -- a chart's signature makes no container image of it, nor does its last version, deleted; a build
              -- cache alone, or nothing, is one's
              AND ($3 IS NULL OR CASE WHEN $3 THEN h.charts ELSE h.images OR NOT h.charts END)
            ORDER BY r.name"#,
        project_id,
        id,
        charts
    )
    .fetch_all(e)
    .await?;
    for r in &mut found {
        match r.newest_is_sha {
            true => r.newest_tags.sort_by_key(|t| t.len()),
            false => most_precise_first(&mut r.newest_tags),
        }
    }
    Ok(found)
}

/// Every repository of every project (for the catalog), at most `limit`; the
/// caller filters by access.
pub async fn all_repositories(e: impl PgExecutor<'_>, limit: i64) -> Result<Vec<(Repository, String)>> {
    let rows = sqlx::query!(
        "SELECT r.id, r.project_id, r.name, r.created_at, rt.path AS full_path FROM registry_repositories r
           JOIN routes rt ON rt.source_type = 'project' AND rt.source_id = r.project_id
          ORDER BY rt.path, r.name LIMIT $1",
        limit
    )
    .fetch_all(e)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| (Repository { id: r.id, project_id: r.project_id, name: r.name, created_at: r.created_at }, r.full_path))
        .collect())
}

/// Repositories nothing was ever kept in, or no longer is (a push that failed,
/// the last tag deleted and its layers collected), a day after they were made.
/// Locked first, then looked at again: a push may have begun in one meanwhile.
pub async fn delete_empty_repositories(c: &mut PgConnection) -> Result<u64> {
    let empty = sqlx::query_scalar!(
        "SELECT r.id FROM registry_repositories r
          WHERE r.created_at < now() - interval '1 day'
            AND NOT EXISTS (SELECT 1 FROM registry_manifests m WHERE m.repository_id = r.id)
            AND NOT EXISTS (SELECT 1 FROM registry_repository_blobs l WHERE l.repository_id = r.id)
            AND NOT EXISTS (SELECT 1 FROM registry_uploads u WHERE u.repository_id = r.id)
            FOR UPDATE SKIP LOCKED"
    )
    .fetch_all(&mut *c)
    .await?;
    Ok(sqlx::query!(
        "DELETE FROM registry_repositories r
          WHERE r.id = ANY($1)
            AND NOT EXISTS (SELECT 1 FROM registry_manifests m WHERE m.repository_id = r.id)
            AND NOT EXISTS (SELECT 1 FROM registry_repository_blobs l WHERE l.repository_id = r.id)
            AND NOT EXISTS (SELECT 1 FROM registry_uploads u WHERE u.repository_id = r.id)",
        &empty
    )
    .execute(&mut *c)
    .await?
    .rows_affected())
}

/// Delete an image repository. `charts`: only its Helm charts, or only the rest, where it holds both
/// (a chart pushed under its image's name).
pub async fn delete_repository(c: &mut PgConnection, id: i64, charts: Option<bool>) -> Result<()> {
    if let Some(charts) = charts {
        let both = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
                               WHERE t.repository_id = $1 AND coalesce(m.kind, 'image') = CASE WHEN $2 THEN 'image' ELSE 'chart' END) AS "both!""#,
            id,
            charts
        )
        .fetch_one(&mut *c)
        .await?;
        if both {
            sqlx::query!(
                "DELETE FROM registry_tags t USING registry_manifests m
                  WHERE t.repository_id = $1 AND m.id = t.manifest_id AND $2 = (m.kind IS NOT DISTINCT FROM 'chart')",
                id,
                charts
            )
            .execute(c)
            .await?;
            return Ok(());
        }
    }
    sqlx::query!("DELETE FROM registry_repositories WHERE id = $1", id).execute(c).await?;
    Ok(())
}

// ------------------------------------------------------------------ blobs

/// Size of a blob linked to the repository.
pub async fn linked_blob(e: impl PgExecutor<'_>, repository_id: i64, digest: &str) -> Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT b.size FROM registry_blobs b JOIN registry_repository_blobs l ON l.digest = b.digest
          WHERE l.repository_id = $1 AND b.digest = $2",
        repository_id,
        digest
    )
    .fetch_optional(e)
    .await
}

pub async fn blob_exists(e: impl PgExecutor<'_>, digest: &str) -> Result<Option<i64>> {
    sqlx::query_scalar!("SELECT size FROM registry_blobs WHERE digest = $1", digest).fetch_optional(e).await
}

/// Record a stored blob (if new) and link it to the repository.
pub async fn add_blob(c: &mut PgConnection, repository_id: i64, digest: &str, size: i64) -> Result<()> {
    sqlx::query!("INSERT INTO registry_blobs (digest, size) VALUES ($1, $2) ON CONFLICT (digest) DO NOTHING", digest, size)
        .execute(&mut *c)
        .await?;
    link_blob(&mut *c, repository_id, digest).await
}

/// Link a blob to the repository (an upload, a mount). A link's `created_at`
/// is when the repository last used the blob: the garbage collector's grace
/// day counts from it, so linking again restarts it.
pub async fn link_blob(e: impl PgExecutor<'_>, repository_id: i64, digest: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO registry_repository_blobs (repository_id, digest) VALUES ($1, $2)
         ON CONFLICT (repository_id, digest) DO UPDATE SET created_at = now()",
    )
    .bind(repository_id)
    .bind(digest)
    .execute(e)
    .await?;
    Ok(())
}

/// A client asked for a blob the repository has (a push checks which layers it
/// can skip, then names them in its manifest): the link counts as used now.
/// At most a write an hour per link.
pub async fn touch_link(e: impl PgExecutor<'_>, repository_id: i64, digest: &str) -> Result<()> {
    sqlx::query(
        "UPDATE registry_repository_blobs SET created_at = now()
          WHERE repository_id = $1 AND digest = $2 AND created_at < now() - interval '1 hour'",
    )
    .bind(repository_id)
    .bind(digest)
    .execute(e)
    .await?;
    Ok(())
}

/// For a manifest being stored, in its transaction: mark the links of the
/// blobs it names as used (a garbage collection deleting them meanwhile then
/// sees them new and keeps them), and return those the repository lacks.
pub async fn hold_links(c: &mut PgConnection, repository_id: i64, digests: &[String]) -> Result<Vec<String>> {
    let held: Vec<String> = sqlx::query_scalar(
        "UPDATE registry_repository_blobs SET created_at = now() WHERE repository_id = $1 AND digest = ANY($2) RETURNING digest",
    )
    .bind(repository_id)
    .bind(digests)
    .fetch_all(&mut *c)
    .await?;
    Ok(digests.iter().filter(|d| !held.contains(d)).cloned().collect())
}

/// One writer or remover of a blob's file at a time (an upload completing,
/// the deletion queue), for the rest of the transaction: files are named by
/// their content, so a blob pushed again reuses the name of one being deleted.
pub async fn lock_blob(c: &mut PgConnection, digest: &str) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(format!("registry-blob:{digest}")).execute(&mut *c).await?;
    Ok(())
}

pub async fn unlink_blob(e: impl PgExecutor<'_>, repository_id: i64, digest: &str) -> Result<bool> {
    Ok(sqlx::query!("DELETE FROM registry_repository_blobs WHERE repository_id = $1 AND digest = $2", repository_id, digest)
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

/// Of `digests`, those linked to the repository.
pub async fn linked_of(e: impl PgExecutor<'_>, repository_id: i64, digests: &[String]) -> Result<Vec<String>> {
    sqlx::query_scalar!(
        "SELECT digest FROM registry_repository_blobs WHERE repository_id = $1 AND digest = ANY($2)",
        repository_id,
        digests
    )
    .fetch_all(e)
    .await
}

pub async fn blob_sizes(e: impl PgExecutor<'_>, digests: &[String]) -> Result<i64> {
    Ok(sqlx::query_scalar!("SELECT COALESCE(sum(size), 0)::bigint FROM registry_blobs WHERE digest = ANY($1)", digests)
        .fetch_one(e)
        .await?
        .unwrap_or(0))
}

// ------------------------------------------------------------------ manifests and tags

#[derive(Debug, Clone)]
pub struct Manifest {
    pub id: i64,
    pub repository_id: i64,
    pub digest: String,
    pub media_type: String,
    pub payload: Vec<u8>,
    pub blob_digests: Vec<String>,
    pub manifest_digests: Vec<String>,
    pub total_size: i64,
    pub subject: Option<String>,
    pub created_at: DateTime<Utc>,
}

pub struct NewManifest<'a> {
    pub repository_id: i64,
    pub digest: &'a str,
    pub media_type: &'a str,
    pub payload: &'a [u8],
    pub blob_digests: &'a [String],
    pub manifest_digests: &'a [String],
    pub total_size: i64,
    pub subject: Option<&'a str>,
    /// What it runs on; None when that could not be read.
    pub platforms: Option<&'a [String]>,
    pub kind: ManifestKind,
}

/// Store a manifest. `created_at` is when it was last pushed: the garbage
/// collector's grace hour counts from it, so pushing one again restarts it.
pub async fn put_manifest(e: impl PgExecutor<'_>, m: NewManifest<'_>) -> Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO registry_manifests (repository_id, digest, media_type, payload, blob_digests, manifest_digests, total_size, subject, platforms, kind)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (repository_id, digest) DO UPDATE SET media_type = EXCLUDED.media_type, created_at = now(),
                platforms = coalesce(EXCLUDED.platforms, registry_manifests.platforms),
                -- told from the platforms: not known this time, it stays what it was
                kind = CASE WHEN EXCLUDED.platforms IS NULL THEN coalesce(registry_manifests.kind, EXCLUDED.kind) ELSE EXCLUDED.kind END
         RETURNING id",
        m.repository_id,
        m.digest,
        m.media_type,
        m.payload,
        m.blob_digests,
        m.manifest_digests,
        m.total_size,
        m.subject,
        m.platforms,
        m.kind as ManifestKind
    )
    .fetch_one(e)
    .await
}

pub async fn manifest(e: impl PgExecutor<'_>, repository_id: i64, digest: &str) -> Result<Option<Manifest>> {
    sqlx::query_as!(
        Manifest,
        "SELECT id, repository_id, digest, media_type, payload, blob_digests, manifest_digests, total_size, subject, created_at
           FROM registry_manifests WHERE repository_id = $1 AND digest = $2",
        repository_id,
        digest
    )
    .fetch_optional(e)
    .await
}

pub async fn manifest_by_tag(e: impl PgExecutor<'_>, repository_id: i64, tag: &str) -> Result<Option<Manifest>> {
    sqlx::query_as!(
        Manifest,
        "SELECT m.id, m.repository_id, m.digest, m.media_type, m.payload, m.blob_digests, m.manifest_digests, m.total_size, m.subject, m.created_at
           FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id WHERE t.repository_id = $1 AND t.name = $2",
        repository_id,
        tag
    )
    .fetch_optional(e)
    .await
}

/// What an index needs to know of a manifest it lists.
#[derive(Debug, Clone)]
pub struct ListedManifest {
    pub digest: String,
    pub total_size: i64,
    /// What it runs on; None when that is not known.
    pub platforms: Option<Vec<String>>,
}

/// Of `digests`, the manifests the repository has, without their content.
pub async fn manifests_of(e: impl PgExecutor<'_>, repository_id: i64, digests: &[String]) -> Result<Vec<ListedManifest>> {
    sqlx::query_as!(
        ListedManifest,
        "SELECT digest, total_size, platforms FROM registry_manifests WHERE repository_id = $1 AND digest = ANY($2)",
        repository_id,
        digests
    )
    .fetch_all(e)
    .await
}

/// Of `digests`, the manifests the repository has, in no order.
pub async fn manifests(e: impl PgExecutor<'_>, repository_id: i64, digests: &[String]) -> Result<Vec<Manifest>> {
    sqlx::query_as!(
        Manifest,
        "SELECT id, repository_id, digest, media_type, payload, blob_digests, manifest_digests, total_size, subject, created_at
           FROM registry_manifests WHERE repository_id = $1 AND digest = ANY($2)",
        repository_id,
        digests
    )
    .fetch_all(e)
    .await
}

/// For an index being stored, in its transaction: mark the manifests it lists
/// as just pushed (a garbage collection deleting them meanwhile then keeps
/// them), and return those the repository lacks.
pub async fn hold_manifests(c: &mut PgConnection, repository_id: i64, digests: &[String]) -> Result<Vec<String>> {
    let held = sqlx::query_scalar!(
        "UPDATE registry_manifests SET created_at = now() WHERE repository_id = $1 AND digest = ANY($2) RETURNING digest",
        repository_id,
        digests
    )
    .fetch_all(&mut *c)
    .await?;
    Ok(digests.iter().filter(|d| !held.contains(d)).cloned().collect())
}

/// What a manifest runs on, once read, and what it holds then.
pub async fn set_platforms(
    e: impl PgExecutor<'_>,
    repository_id: i64,
    digest: &str,
    platforms: &[String],
    kind: ManifestKind,
) -> Result<()> {
    sqlx::query!(
        "UPDATE registry_manifests SET platforms = $3, kind = $4 WHERE repository_id = $1 AND digest = $2",
        repository_id,
        digest,
        platforms,
        kind as ManifestKind
    )
    .execute(e)
    .await?;
    Ok(())
}

/// A manifest pushed before what it holds was kept.
#[derive(Debug, Clone)]
pub struct Unlooked {
    pub id: i64,
    pub payload: Vec<u8>,
    pub platforms: Option<Vec<String>>,
}

/// Manifests nobody looked at yet, a project's or any, at most `limit`.
pub async fn unlooked(e: impl PgExecutor<'_>, project_id: Option<i64>, limit: i64) -> Result<Vec<Unlooked>> {
    sqlx::query_as!(
        Unlooked,
        "SELECT m.id, m.payload, m.platforms FROM registry_manifests m JOIN registry_repositories r ON r.id = m.repository_id
          WHERE m.kind IS NULL AND ($1::bigint IS NULL OR r.project_id = $1) LIMIT $2",
        project_id,
        limit
    )
    .fetch_all(e)
    .await
}

/// What each of these manifests holds: what is no image runs on nothing.
pub async fn set_kinds(e: impl PgExecutor<'_>, found: &[(i64, ManifestKind)]) -> Result<()> {
    let (ids, kinds): (Vec<i64>, Vec<ManifestKind>) = found.iter().copied().unzip();
    sqlx::query!(
        "UPDATE registry_manifests m SET kind = f.kind, platforms = CASE WHEN f.kind = 'image' THEN m.platforms ELSE '{}' END
           FROM unnest($1::bigint[], $2::text[]) AS f (id, kind) WHERE m.id = f.id AND m.kind IS NULL",
        &ids,
        &kinds as &[ManifestKind]
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Manifests whose `subject` is `digest` (OCI referrers).
pub async fn referrers(e: impl PgExecutor<'_>, repository_id: i64, digest: &str) -> Result<Vec<Manifest>> {
    sqlx::query_as!(
        Manifest,
        "SELECT id, repository_id, digest, media_type, payload, blob_digests, manifest_digests, total_size, subject, created_at
           FROM registry_manifests WHERE repository_id = $1 AND subject = $2 ORDER BY id",
        repository_id,
        digest
    )
    .fetch_all(e)
    .await
}

pub async fn delete_manifest(e: impl PgExecutor<'_>, repository_id: i64, digest: &str) -> Result<bool> {
    Ok(sqlx::query!("DELETE FROM registry_manifests WHERE repository_id = $1 AND digest = $2", repository_id, digest)
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

/// Who pushes a tag: the person (or the one a job runs for), and the job's token.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pusher {
    pub user_id: Option<i64>,
    pub job_token_id: Option<i64>,
}

/// Whether a tag says a commit's sha by itself; else it may still, by the commit it is given.
pub async fn says_sha(e: impl PgExecutor<'_>, tag: &str) -> Result<bool> {
    sqlx::query_scalar!(r#"SELECT registry_tag_sha($1, NULL) IS NOT NULL AS "says!""#, tag).fetch_one(e).await
}

/// `named`: the project's commit that a part of the tag begins, looked for where the tag alone doesn't tell.
pub async fn set_tag(
    e: impl PgExecutor<'_>,
    repository_id: i64,
    name: &str,
    manifest_id: i64,
    by: Pusher,
    named: Option<&str>,
) -> Result<()> {
    // read here, not trusted: a token outlives a person or a job deleted meanwhile
    sqlx::query!(
        "INSERT INTO registry_tags (repository_id, name, manifest_id, pushed_by, build_id, sha)
         VALUES ($1, $2, $3, (SELECT id FROM users WHERE id = $4), (SELECT build_id FROM ci_job_tokens WHERE id = $5),
                 (SELECT coalesce(registry_tag_sha($2, (SELECT p.sha FROM ci_job_tokens k JOIN ci_builds b ON b.id = k.build_id
                                                          JOIN ci_pipelines p ON p.id = b.pipeline_id WHERE k.id = $5)),
                                  registry_tag_sha($2, $6))
                    FROM registry_manifests m WHERE m.id = $3 AND m.kind IS DISTINCT FROM 'chart'))
         ON CONFLICT (repository_id, name) DO UPDATE SET manifest_id = EXCLUDED.manifest_id, updated_at = now(),
                pushed_by = EXCLUDED.pushed_by, build_id = EXCLUDED.build_id, sha = EXCLUDED.sha",
        repository_id,
        name,
        manifest_id,
        by.user_id,
        by.job_token_id,
        named
    )
    .execute(e)
    .await?;
    Ok(())
}

pub async fn delete_tag(e: impl PgExecutor<'_>, repository_id: i64, name: &str) -> Result<bool> {
    Ok(sqlx::query!("DELETE FROM registry_tags WHERE repository_id = $1 AND name = $2", repository_id, name)
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

/// Delete the tags of these manifests, but of one pushed again since it was read (a tag of its own is
/// new, or was pushed since): that one keeps them all. `(repository, tag)` of those that went.
pub async fn delete_unmoved(e: impl PgExecutor<'_>, all: &[&TaggedManifest]) -> Result<Vec<(i64, String)>> {
    let tags = || all.iter().flat_map(|m| m.tags.iter().map(move |t| (m.id, t)));
    let ids: Vec<i64> = tags().map(|(id, _)| id).collect();
    let names: Vec<String> = tags().map(|(_, t)| t.name.clone()).collect();
    let read: Vec<DateTime<Utc>> = tags().map(|(_, t)| t.updated_at).collect();
    Ok(sqlx::query!(
        "WITH old AS (SELECT * FROM unnest($1::bigint[], $2::text[], $3::timestamptz[]) AS o (manifest_id, name, updated_at))
         DELETE FROM registry_tags t
          WHERE t.manifest_id = ANY($1)
            AND NOT EXISTS (SELECT 1 FROM registry_tags n LEFT JOIN old USING (manifest_id, name, updated_at)
                             WHERE n.manifest_id = t.manifest_id AND old.name IS NULL)
          RETURNING t.repository_id, t.name",
        &ids,
        &names,
        &read
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| (r.repository_id, r.name))
    .collect())
}

/// A tag and when it was pushed last.
#[derive(Debug, Clone)]
pub struct Tag {
    pub name: String,
    /// Whether it says a commit's sha; else it is a name.
    pub is_sha: bool,
    pub updated_at: DateTime<Utc>,
}

/// What a cleanup keeps or removes: an image, a chart, a build cache… with all its tags.
#[derive(Debug, Clone)]
pub struct TaggedManifest {
    pub id: i64,
    pub repository_id: i64,
    /// Its image's name, below the project's path.
    pub repository: String,
    pub digest: String,
    pub kind: ManifestKind,
    /// What it says it is attached to (a signature).
    pub subject: Option<String>,
    /// Those an index lists.
    pub manifest_digests: Vec<String>,
    /// The most precise first.
    pub tags: Vec<Tag>,
}

/// All that a project has tagged, by image name.
pub async fn tagged_manifests(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<TaggedManifest>> {
    let rows = sqlx::query!(
        r#"SELECT m.id, m.repository_id, r.name AS repository, m.digest, coalesce(m.kind, 'image') AS "kind!: ManifestKind",
                  m.subject, m.manifest_digests, t.names AS "names!", t.shas AS "shas!", t.pushed AS "pushed!"
             FROM registry_repositories r
             JOIN LATERAL (SELECT manifest_id, array_agg(name ORDER BY name) AS names, array_agg(sha IS NOT NULL ORDER BY name) AS shas,
                                  array_agg(updated_at ORDER BY name) AS pushed
                             FROM registry_tags WHERE repository_id = r.id GROUP BY manifest_id) t ON true
             JOIN registry_manifests m ON m.id = t.manifest_id
            WHERE r.project_id = $1 ORDER BY r.name, m.id"#,
        project_id
    )
    .fetch_all(e)
    .await?;
    let of = |names: Vec<String>, shas: Vec<bool>, pushed: Vec<DateTime<Utc>>| {
        let tags = names.into_iter().zip(shas).zip(pushed);
        let mut tags: Vec<Tag> = tags.map(|((name, is_sha), updated_at)| Tag { name, is_sha, updated_at }).collect();
        tags.sort_by_cached_key(|t| (t.is_sha, precision(&t.name)));
        tags
    };
    Ok(rows
        .into_iter()
        .map(|r| TaggedManifest {
            id: r.id,
            repository_id: r.repository_id,
            repository: r.repository,
            digest: r.digest,
            kind: r.kind,
            subject: r.subject,
            manifest_digests: r.manifest_digests,
            tags: of(r.names, r.shas, r.pushed),
        })
        .collect())
}

/// Where a project's newest image, or its newest that has a name, was never read (pushed before its
/// platforms were kept), so that it may be none: `(repository, digest)`; `id`: of that repository alone.
pub async fn unread_newest(e: impl PgExecutor<'_>, project_id: i64, id: Option<i64>) -> Result<Vec<(i64, String)>> {
    Ok(sqlx::query!(
        r#"SELECT DISTINCT n.repository_id AS "repository_id!", n.digest AS "digest!" FROM (
             SELECT r.id AS repository_id, i.digest, i.platforms FROM registry_repositories r
              CROSS JOIN LATERAL (
                    (SELECT m.digest, m.platforms FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
                      WHERE t.repository_id = r.id AND cardinality(m.platforms) IS DISTINCT FROM 0
                      ORDER BY t.updated_at DESC, t.name LIMIT 1)
                    UNION ALL
                    (SELECT m.digest, m.platforms FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
                      WHERE t.repository_id = r.id AND t.sha IS NULL AND cardinality(m.platforms) IS DISTINCT FROM 0
                      ORDER BY t.updated_at DESC, t.name LIMIT 1)) i
              WHERE r.project_id = $1 AND ($2::bigint IS NULL OR r.id = $2)
         ) n WHERE n.platforms IS NULL"#,
        project_id,
        id
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| (r.repository_id, r.digest))
    .collect())
}

/// Each image repository of a project with the tag of its most recently pushed image (of
/// whatever it holds, a build cache or a chart, where there is no image):
/// `(repository name, tag)`, by repository name.
pub async fn newest_tags(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<(String, String)>> {
    Ok(sqlx::query!(
        "SELECT r.name AS repo, t.name AS tag FROM (
             SELECT DISTINCT ON (t.repository_id) t.repository_id, t.name FROM registry_tags t
               JOIN registry_repositories r ON r.id = t.repository_id
               JOIN registry_manifests m ON m.id = t.manifest_id
              WHERE r.project_id = $1
              ORDER BY t.repository_id, coalesce(cardinality(m.platforms) = 0, false), t.updated_at DESC, t.name
         ) t JOIN registry_repositories r ON r.id = t.repository_id ORDER BY r.name",
        project_id
    )
    .fetch_all(e)
    .await?
    .into_iter()
    .map(|r| (r.repo, r.tag))
    .collect())
}

/// A tag as the registry's pages show it.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ImageTag {
    pub name: String,
    pub digest: String,
    pub media_type: String,
    pub total_size: i64,
    /// When it was pushed last.
    pub updated_at: DateTime<Utc>,
    /// Whether it says a commit's sha (`e37a083f`, `main-e37a083f`); else it is a name.
    pub is_sha: bool,
    /// `linux/amd64`…: empty for what is no image (a chart, a signature), null when unknown.
    pub platforms: Option<Vec<String>>,
    pub kind: ManifestKind,
    /// The username of who pushed it, or of who its job ran for.
    pub pushed_by: Option<String>,
    /// The CI job that pushed it.
    pub job_id: Option<i64>,
    pub job_name: Option<String>,
    pub pipeline_iid: Option<i64>,
    /// The project's commit it was built from: the one it says; a name's, the one its job ran on, unless the
    /// other tags of its image all say another.
    pub sha: Option<String>,
    pub commit_title: Option<String>,
    /// The sha it says, or another tag of its image (its job's first), as it is written: `sha` is still its job's.
    #[serde(skip)]
    pub said: Option<String>,
}

/// The repository's tags whose name holds `search` (any case), or the one named
/// `name`, the last pushed first.
pub async fn image_tags(
    e: impl PgExecutor<'_>,
    repository_id: i64,
    search: &str,
    name: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<ImageTag>> {
    sqlx::query_as!(
        ImageTag,
        r#"SELECT t.name, m.digest, m.media_type, m.total_size, t.updated_at, t.sha IS NOT NULL AS "is_sha!", m.platforms,
                  coalesce(m.kind, 'image') AS "kind!: ManifestKind", u.username AS "pushed_by?",
                  b.id AS "job_id?", b.name AS "job_name?", p.iid AS "pipeline_iid?", p.sha AS "sha?", p.commit_title,
                  coalesce(t.sha, (SELECT o.sha FROM registry_tags o WHERE o.manifest_id = t.manifest_id AND o.sha IS NOT NULL
                                    ORDER BY starts_with(p.sha, o.sha) DESC NULLS LAST, length(o.name), o.updated_at DESC, o.name
                                    LIMIT 1)) AS said
             FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
             LEFT JOIN users u ON u.id = t.pushed_by
             LEFT JOIN ci_builds b ON b.id = t.build_id
             LEFT JOIN ci_pipelines p ON p.id = b.pipeline_id
            WHERE t.repository_id = $1 AND position(lower($2) IN lower(t.name)) > 0 AND ($3::text IS NULL OR t.name = $3)
            ORDER BY t.updated_at DESC, t.name LIMIT $4 OFFSET $5"#,
        repository_id,
        search,
        name,
        limit,
        offset
    )
    .fetch_all(e)
    .await
}

/// The repository's tag of that name.
pub async fn image_tag(e: impl PgExecutor<'_>, repository_id: i64, name: &str) -> Result<Option<ImageTag>> {
    Ok(image_tags(e, repository_id, "", Some(name), 1, 0).await?.pop())
}

pub async fn count_tags(e: impl PgExecutor<'_>, repository_id: i64, search: &str) -> Result<i64> {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM registry_tags WHERE repository_id = $1 AND position(lower($2) IN lower(name)) > 0"#,
        repository_id,
        search
    )
    .fetch_one(e)
    .await
}

/// An image with all its tags, as its page lists them: or a chart, a build cache, a signature.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct TaggedImage {
    pub digest: String,
    pub kind: ManifestKind,
    pub total_size: i64,
    /// `linux/amd64`…: empty for what is no image (a chart, a signature), null when unknown.
    pub platforms: Option<Vec<String>>,
    /// Its tags that are names: those the search found first, then the most precise first (`1.3.0`, `1.3`,
    /// `latest`); a hundred at most.
    pub names: Vec<String>,
    pub names_count: i64,
    /// Those that say a commit's sha: those the search found first, then the shortest first (`e37a083f`,
    /// `main-e37a083f`); a hundred at most.
    pub shas: Vec<String>,
    pub shas_count: i64,
    /// When it was pushed last, under any of its names, or of its shas: those it is listed by.
    pub updated_at: DateTime<Utc>,
    /// The username of who did, or of who their job ran for.
    pub pushed_by: Option<String>,
    /// The CI job that did.
    pub job_id: Option<i64>,
    pub job_name: Option<String>,
    pub pipeline_iid: Option<i64>,
    /// The project's commit it was built from: listed by its shas, the one the first of them says; by its
    /// names, the one its job ran on, unless its shas all say another.
    pub sha: Option<String>,
    pub commit_title: Option<String>,
    /// What that sha is, as it is written: `sha` is still its job's.
    #[serde(skip)]
    pub said: Option<String>,
}

/// What images are listed by, those of one with the others apart: an image pushed at each commit would bury
/// the names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListedBy {
    /// Their names: `1.3.0`, `latest`.
    Name,
    /// The sha of their commit, which one of their tags says: `e37a083f`, `main-e37a083f`.
    Sha,
}

/// The repository's images that have a name, or a sha (`by`), the last pushed first, each with all its tags
/// once one of those holds `search` (any case), or says the sha that `search` starts with. `charts`: its
/// Helm charts only, or only the rest.
pub async fn tagged_images(
    e: impl PgExecutor<'_>,
    repository_id: i64,
    search: &str,
    charts: Option<bool>,
    by: ListedBy,
    limit: i64,
    offset: i64,
) -> Result<Vec<TaggedImage>> {
    let mut found = sqlx::query_as!(
        TaggedImage,
        r#"SELECT m.digest, coalesce(m.kind, 'image') AS "kind!: ManifestKind", m.total_size, m.platforms,
                  ARRAY(SELECT o.name FROM registry_tags o WHERE o.manifest_id = m.id AND o.sha IS NULL
                         ORDER BY position(lower($2) IN lower(o.name)) = 0, o.updated_at DESC, o.name LIMIT 100) AS "names!",
                  c.names AS "names_count!", s.shas AS "shas!", c.shas AS "shas_count!",
                  -- the same image may be pushed again by a later commit: its name stays its own job's
                  CASE WHEN $6 THEN s.said
                       ELSE (SELECT o.sha FROM registry_tags o WHERE o.manifest_id = m.id AND o.sha IS NOT NULL
                              ORDER BY starts_with(p.sha, o.sha) DESC NULLS LAST, length(o.name), o.updated_at DESC, o.name LIMIT 1)
                   END AS said,
                  l.updated_at, u.username AS "pushed_by?",
                  b.id AS "job_id?", b.name AS "job_name?", p.iid AS "pipeline_iid?", p.sha AS "sha?", p.commit_title
             FROM (SELECT t.manifest_id, max(t.updated_at) AS updated_at
                     FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
                    WHERE t.repository_id = $1 AND (t.sha IS NOT NULL) = $6
                      AND ($3::bool IS NULL OR $3 = (m.kind IS NOT DISTINCT FROM 'chart'))
                    GROUP BY t.manifest_id HAVING bool_or(position(lower($2) IN lower(t.name)) > 0 OR starts_with(lower($2), t.sha))
                    ORDER BY max(t.updated_at) DESC, t.manifest_id DESC LIMIT $4 OFFSET $5) i
             JOIN registry_manifests m ON m.id = i.manifest_id
            CROSS JOIN LATERAL (SELECT count(*) FILTER (WHERE o.sha IS NULL) AS names, count(o.sha) AS shas
                                  FROM registry_tags o WHERE o.manifest_id = m.id) c
            CROSS JOIN LATERAL (SELECT coalesce(array_agg(f.name), '{}') AS shas, (array_agg(f.sha))[1] AS said
                                  FROM (SELECT o.name, o.sha FROM registry_tags o WHERE o.manifest_id = m.id AND o.sha IS NOT NULL
                                         ORDER BY position(lower($2) IN lower(o.name)) = 0 AND NOT starts_with(lower($2), o.sha),
                                                  length(o.name), o.updated_at DESC, o.name LIMIT 100) f) s
             JOIN LATERAL (SELECT o.updated_at, o.pushed_by, o.build_id FROM registry_tags o
                            WHERE o.manifest_id = m.id AND (o.sha IS NOT NULL) = $6
                            ORDER BY o.updated_at DESC, o.name LIMIT 1) l ON true
             LEFT JOIN users u ON u.id = l.pushed_by
             LEFT JOIN ci_builds b ON b.id = l.build_id
             LEFT JOIN ci_pipelines p ON p.id = b.pipeline_id
            ORDER BY i.updated_at DESC, m.id DESC"#,
        repository_id,
        search,
        charts,
        limit,
        offset,
        by == ListedBy::Sha
    )
    .fetch_all(e)
    .await?;
    let search = search.to_lowercase();
    for i in &mut found {
        i.names.sort_by_cached_key(|t| (!t.to_lowercase().contains(&search), precision(t)));
    }
    Ok(found)
}

/// How much of a repository a search finds.
#[derive(Debug, Clone, Copy)]
pub struct Found {
    /// Images, among those `tagged_images` lists.
    pub images: i64,
    /// Tags, whatever the images are listed by.
    pub names: i64,
    pub shas: i64,
}

pub async fn count_images(e: impl PgExecutor<'_>, repository_id: i64, search: &str, charts: Option<bool>, by: ListedBy) -> Result<Found> {
    sqlx::query_as!(
        Found,
        r#"SELECT count(DISTINCT t.manifest_id) FILTER (WHERE (t.sha IS NOT NULL) = $4) AS "images!",
                  count(*) FILTER (WHERE t.sha IS NULL) AS "names!", count(t.sha) AS "shas!"
             FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
            WHERE t.repository_id = $1 AND (position(lower($2) IN lower(t.name)) > 0 OR starts_with(lower($2), t.sha))
              AND ($3::bool IS NULL OR $3 = (m.kind IS NOT DISTINCT FROM 'chart'))"#,
        repository_id,
        search,
        charts,
        by == ListedBy::Sha
    )
    .fetch_one(e)
    .await
}

/// What a repository's images are best listed by: their names, unless none of them has one.
pub async fn listed_by(e: impl PgExecutor<'_>, repository_id: i64) -> Result<ListedBy> {
    let shas_alone = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM registry_tags t WHERE t.repository_id = $1 AND t.sha IS NOT NULL)
              AND NOT EXISTS (SELECT 1 FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
                               WHERE t.repository_id = $1 AND t.sha IS NULL AND coalesce(m.kind, 'image') = 'image') AS "shas_alone!""#,
        repository_id
    )
    .fetch_one(e)
    .await?;
    Ok(if shas_alone { ListedBy::Sha } else { ListedBy::Name })
}

/// An image, or a chart, that a CI job pushed.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct BuiltImage {
    pub repository_id: i64,
    /// Below the project's path: `""` for the project's own image.
    pub repository: String,
    pub digest: String,
    pub kind: ManifestKind,
    pub total_size: i64,
    /// `linux/amd64`…, null when unknown.
    pub platforms: Option<Vec<String>>,
    /// Its names that nothing pushed since that job, the most precise first (`1.3.0`, `latest`); a hundred at most.
    pub names: Vec<String>,
    /// Its tags that say a commit's sha, the same, the shortest first (`e37a083f`, `main-e37a083f`).
    pub shas: Vec<String>,
}

/// What a project's job pushed to its registry and still leads somewhere, by name, fifty at most: not the
/// build cache or the signatures it left beside.
pub async fn images_of_build(e: impl PgExecutor<'_>, project_id: i64, build_id: i64) -> Result<Vec<BuiltImage>> {
    let mut found = sqlx::query_as!(
        BuiltImage,
        r#"SELECT r.id AS repository_id, r.name AS repository, m.digest, coalesce(m.kind, 'image') AS "kind!: ManifestKind",
                  m.total_size, m.platforms,
                  coalesce((array_agg(t.name ORDER BY t.updated_at DESC, t.name) FILTER (WHERE t.sha IS NULL))[1:100], '{}') AS "names!",
                  coalesce((array_agg(t.name ORDER BY length(t.name), t.updated_at DESC, t.name) FILTER (WHERE t.sha IS NOT NULL))[1:100], '{}') AS "shas!"
             FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id JOIN registry_repositories r ON r.id = t.repository_id
            WHERE t.build_id = $2 AND r.project_id = $1 AND coalesce(m.kind, 'image') IN ('image', 'chart')
            GROUP BY r.id, m.id ORDER BY r.name, max(t.updated_at) DESC LIMIT 50"#,
        project_id,
        build_id
    )
    .fetch_all(e)
    .await?;
    for i in &mut found {
        most_precise_first(&mut i.names);
    }
    Ok(found)
}

/// The image, or the chart, a project pushed last.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct NewestImage {
    pub repository_id: i64,
    /// Below the project's path: `""` for the project's own image.
    pub repository: String,
    pub kind: ManifestKind,
    /// Its most precise name (`1.3.0` rather than `latest`); its commit's sha where no image has a name.
    pub tag: String,
    pub updated_at: DateTime<Utc>,
    /// How many more of the project's image repositories hold an image (a chart, for a chart).
    pub others: i64,
}

/// The last pushed under a name of what is of that kind in a project; under a sha, where none has a name.
pub async fn newest_of(e: impl PgExecutor<'_>, project_id: i64, kind: ManifestKind) -> Result<Option<NewestImage>> {
    let found = sqlx::query!(
        r#"WITH newest AS (
                SELECT r.id, r.name, coalesce(named.manifest_id, said.manifest_id) AS manifest_id,
                       coalesce(named.updated_at, said.updated_at) AS updated_at, named.manifest_id IS NULL AS is_sha
                  FROM registry_repositories r
                  LEFT JOIN LATERAL (SELECT t.manifest_id, t.updated_at FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
                                      WHERE t.repository_id = r.id AND t.sha IS NULL AND coalesce(m.kind, 'image') = $2
                                      ORDER BY t.updated_at DESC, t.name LIMIT 1) named ON true
                  -- by a sha, looked for only where nothing has a name
                  LEFT JOIN LATERAL (SELECT t.manifest_id, t.updated_at FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
                                      WHERE named.manifest_id IS NULL AND t.repository_id = r.id AND t.sha IS NOT NULL
                                        AND coalesce(m.kind, 'image') = $2
                                      ORDER BY t.updated_at DESC, t.name LIMIT 1) said ON true
                 WHERE r.project_id = $1 AND coalesce(named.manifest_id, said.manifest_id) IS NOT NULL)
           SELECT id, name, updated_at AS "updated_at!", is_sha AS "is_sha!", (SELECT count(*) - 1 FROM newest) AS "others!",
                  ARRAY(SELECT o.name FROM registry_tags o WHERE o.manifest_id = newest.manifest_id AND (o.sha IS NOT NULL) = is_sha
                         ORDER BY length(o.name), o.updated_at DESC, o.name LIMIT 100) AS "tags!"
             FROM newest ORDER BY is_sha, updated_at DESC, id LIMIT 1"#,
        project_id,
        kind as ManifestKind
    )
    .fetch_optional(e)
    .await?;
    Ok(found.and_then(|mut n| {
        if !n.is_sha {
            most_precise_first(&mut n.tags);
        }
        let tag = n.tags.into_iter().next()?;
        Some(NewestImage { repository_id: n.id, repository: n.name, kind, tag, updated_at: n.updated_at, others: n.others })
    }))
}

/// Of a project's registry, what it holds something of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RegistryPart {
    /// Container images, and all that is no chart.
    Containers,
    /// Helm charts.
    Helm,
    /// Python packages (`crate::packages`).
    Python,
}

pub async fn parts(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<RegistryPart>> {
    // as `repositories` lists them
    let found = sqlx::query!(
        r#"SELECT coalesce(bool_or(h.images OR NOT h.charts), false) AS "containers!", coalesce(bool_or(h.charts), false) AS "helm!"
             FROM registry_repositories r
            CROSS JOIN LATERAL (SELECT
                    EXISTS (SELECT 1 FROM registry_manifests m WHERE m.repository_id = r.id AND m.kind = 'chart'
                               AND (EXISTS (SELECT 1 FROM registry_tags t WHERE t.manifest_id = m.id)
                                    OR NOT EXISTS (SELECT 1 FROM registry_tags t WHERE t.repository_id = r.id))) AS charts,
                    -- by its tags, the last first: asked with EXISTS, all the instance's images may be read
                    coalesce((SELECT true FROM registry_tags t JOIN registry_manifests m ON m.id = t.manifest_id
                               WHERE t.repository_id = r.id AND coalesce(m.kind, 'image') = 'image'
                               ORDER BY t.updated_at DESC, t.name LIMIT 1), false) AS images) h
            WHERE r.project_id = $1"#,
        project_id
    )
    .fetch_one(e)
    .await?;
    let has = [(found.containers, RegistryPart::Containers), (found.helm, RegistryPart::Helm)];
    Ok(has.into_iter().filter_map(|(has, part)| has.then_some(part)).collect())
}

/// The other tags on the same manifest, at most `limit`: the names, the most precise first, then those that
/// say a commit's sha, the shortest first.
pub async fn same_tags(e: impl PgExecutor<'_>, repository_id: i64, name: &str, limit: i64) -> Result<(Vec<String>, Vec<String>)> {
    let found = sqlx::query!(
        r#"SELECT o.name, o.sha IS NOT NULL AS "is_sha!" FROM registry_tags t
             JOIN registry_tags o ON o.manifest_id = t.manifest_id AND o.name <> t.name
            WHERE t.repository_id = $1 AND t.name = $2
            ORDER BY o.sha IS NOT NULL, length(o.name), o.updated_at DESC, o.name LIMIT $3"#,
        repository_id,
        name,
        limit
    )
    .fetch_all(e)
    .await?;
    let (shas, names): (Vec<_>, Vec<_>) = found.into_iter().partition(|t| t.is_sha);
    let mut names: Vec<String> = names.into_iter().map(|t| t.name).collect();
    most_precise_first(&mut names);
    Ok((names, shas.into_iter().map(|t| t.name).collect()))
}

/// Tags in name order, after `last`, at most `limit`.
pub async fn tags(e: impl PgExecutor<'_>, repository_id: i64, last: &str, limit: i64) -> Result<Vec<Tag>> {
    sqlx::query_as!(
        Tag,
        r#"SELECT name, sha IS NOT NULL AS "is_sha!", updated_at FROM registry_tags
            WHERE repository_id = $1 AND name > $2 ORDER BY name LIMIT $3"#,
        repository_id,
        last,
        limit
    )
    .fetch_all(e)
    .await
}

// ------------------------------------------------------------------ uploads

#[derive(Debug, Clone)]
pub struct Upload {
    pub id: uuid::Uuid,
    pub repository_id: i64,
    pub size: i64,
    pub parts: i32,
    pub single_digest: Option<String>,
}

pub async fn create_upload(e: impl PgExecutor<'_>, id: uuid::Uuid, repository_id: i64) -> Result<()> {
    sqlx::query!("INSERT INTO registry_uploads (id, repository_id) VALUES ($1, $2)", id, repository_id).execute(e).await?;
    Ok(())
}

pub async fn upload(e: impl PgExecutor<'_>, id: uuid::Uuid, repository_id: i64) -> Result<Option<Upload>> {
    sqlx::query_as!(
        Upload,
        "SELECT id, repository_id, size, parts, single_digest FROM registry_uploads WHERE id = $1 AND repository_id = $2",
        id,
        repository_id
    )
    .fetch_optional(e)
    .await
}

/// Record a part appended at `expected_size` (the upload's size before it);
/// false when someone else appended first.
pub async fn add_upload_part(
    e: impl PgExecutor<'_>,
    id: uuid::Uuid,
    expected_size: i64,
    part_size: i64,
    part_digest: &str,
) -> Result<bool> {
    Ok(sqlx::query!(
        "UPDATE registry_uploads SET size = size + $3, parts = parts + 1,
                single_digest = CASE WHEN parts = 0 THEN $4 ELSE NULL END, updated_at = now()
          WHERE id = $1 AND size = $2",
        id,
        expected_size,
        part_size,
        part_digest
    )
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

pub async fn delete_upload(e: impl PgExecutor<'_>, id: uuid::Uuid) -> Result<()> {
    sqlx::query!("DELETE FROM registry_uploads WHERE id = $1", id).execute(e).await?;
    Ok(())
}

/// Uploads untouched for a day: (id, parts) to remove.
pub async fn stale_uploads(e: impl PgExecutor<'_>) -> Result<Vec<(uuid::Uuid, i32)>> {
    let rows =
        sqlx::query!("SELECT id, parts FROM registry_uploads WHERE updated_at < now() - interval '1 day' LIMIT 500").fetch_all(e).await?;
    Ok(rows.into_iter().map(|r| (r.id, r.parts)).collect())
}

// ------------------------------------------------------------------ cleanup and GC

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CleanupPolicy {
    pub enabled: bool,
    /// Of each image repository, keep the newest N images, each with all its tags; as many Helm charts,
    /// and as many build caches, counted apart. What is attached to an image (a signature, an SBOM)
    /// stays and goes with it.
    pub keep_n: Option<i32>,
    /// Remove those not pushed for this many days.
    pub older_than_days: Option<i32>,
    /// Tags that may be removed (regex, whole name): an image goes when all of its may.
    pub name_regex: String,
    /// Tags that are always kept (regex, whole name), as `latest` is, and their image with them.
    pub name_regex_keep: String,
}

impl Default for CleanupPolicy {
    fn default() -> Self {
        CleanupPolicy {
            enabled: false,
            keep_n: Some(10),
            older_than_days: Some(90),
            name_regex: ".*".into(),
            name_regex_keep: String::new(),
        }
    }
}

pub async fn cleanup_policy(e: impl PgExecutor<'_>, project_id: i64) -> Result<CleanupPolicy> {
    Ok(sqlx::query_as!(
        CleanupPolicy,
        "SELECT enabled, keep_n, older_than_days, name_regex, name_regex_keep FROM registry_cleanup_policies WHERE project_id = $1",
        project_id
    )
    .fetch_optional(e)
    .await?
    .unwrap_or_default())
}

pub async fn set_cleanup_policy(e: impl PgExecutor<'_>, project_id: i64, p: &CleanupPolicy) -> Result<()> {
    sqlx::query!(
        "INSERT INTO registry_cleanup_policies (project_id, enabled, keep_n, older_than_days, name_regex, name_regex_keep)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (project_id) DO UPDATE SET enabled = $2, keep_n = $3, older_than_days = $4, name_regex = $5, name_regex_keep = $6",
        project_id,
        p.enabled,
        p.keep_n,
        p.older_than_days,
        p.name_regex,
        p.name_regex_keep
    )
    .execute(e)
    .await?;
    Ok(())
}

/// Projects whose cleanup policy is due (on, not run in the last day).
pub async fn due_cleanups(e: impl PgExecutor<'_>) -> Result<Vec<i64>> {
    sqlx::query_scalar!(
        "UPDATE registry_cleanup_policies SET last_run_at = now()
          WHERE project_id IN (SELECT c.project_id FROM registry_cleanup_policies c JOIN projects p ON p.id = c.project_id
                                WHERE c.enabled AND p.archived_at IS NULL
                                  AND (c.last_run_at IS NULL OR c.last_run_at < now() - interval '1 day') LIMIT 50)
          RETURNING project_id"
    )
    .fetch_all(e)
    .await
}

/// Untagged manifests that no other manifest lists, older than an hour (a
/// multi-arch push writes children before their index): removed by GC.
pub async fn delete_dangling_manifests(e: impl PgExecutor<'_>) -> Result<u64> {
    Ok(sqlx::query!(
        "DELETE FROM registry_manifests m
          WHERE m.created_at < now() - interval '1 hour'
            AND NOT EXISTS (SELECT 1 FROM registry_tags t WHERE t.manifest_id = m.id)
            AND NOT EXISTS (SELECT 1 FROM registry_manifests p WHERE p.repository_id = m.repository_id AND m.digest = ANY(p.manifest_digests))
            AND (m.subject IS NULL OR NOT EXISTS (SELECT 1 FROM registry_manifests s WHERE s.repository_id = m.repository_id AND s.digest = m.subject))"
    )
    .execute(e)
    .await?
    .rows_affected())
}

/// Links no manifest needs any more (older than a day, so pushes in flight
/// keep theirs), then blobs nothing links: their files go through the
/// deletion queue.
pub async fn delete_unreferenced_blobs(c: &mut PgConnection) -> Result<u64> {
    sqlx::query!(
        "DELETE FROM registry_repository_blobs l
          WHERE l.created_at < now() - interval '1 day'
            AND NOT EXISTS (SELECT 1 FROM registry_manifests m WHERE m.repository_id = l.repository_id AND l.digest = ANY(m.blob_digests))"
    )
    .execute(&mut *c)
    .await?;
    Ok(sqlx::query!(
        "DELETE FROM registry_blobs b
          WHERE b.created_at < now() - interval '1 day'
            AND NOT EXISTS (SELECT 1 FROM registry_repository_blobs l WHERE l.digest = b.digest)"
    )
    .execute(&mut *c)
    .await?
    .rows_affected())
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_say_the_most_first() {
        let mut names = ["latest", "1", "main", "1.3", "v1.3.0", "main-arm64", "20261225"].map(String::from);
        super::most_precise_first(&mut names);
        assert_eq!(names, ["v1.3.0", "1.3", "1", "main-arm64", "20261225", "main", "latest"]);
    }
}
