//! A project's packages (ADR-0034): their versions and files, whatever their format. A file's
//! name is used once in a project, even after the file is deleted (`package_file_names`).

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, PgExecutor};

use crate::Result;

/// Python packages: wheels and source distributions.
pub const PYPI: &str = "pypi";

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Package {
    pub id: i64,
    /// `pypi`.
    pub format: String,
    /// As its format compares names (`my-tool`).
    pub name: String,
    /// As its last upload writes it (`My_Tool`).
    pub display_name: String,
    pub created_at: DateTime<Utc>,
}

pub async fn list(e: impl PgExecutor<'_>, project_id: i64, format: &str) -> Result<Vec<Package>> {
    sqlx::query_as!(
        Package,
        "SELECT id, format, name, display_name, created_at FROM packages WHERE project_id = $1 AND format = $2 ORDER BY name",
        project_id,
        format
    )
    .fetch_all(e)
    .await
}

pub async fn find(e: impl PgExecutor<'_>, project_id: i64, id: i64) -> Result<Option<Package>> {
    sqlx::query_as!(
        Package,
        "SELECT id, format, name, display_name, created_at FROM packages WHERE project_id = $1 AND id = $2",
        project_id,
        id
    )
    .fetch_optional(e)
    .await
}

pub async fn by_name(e: impl PgExecutor<'_>, project_id: i64, format: &str, name: &str) -> Result<Option<Package>> {
    sqlx::query_as!(
        Package,
        "SELECT id, format, name, display_name, created_at FROM packages WHERE project_id = $1 AND format = $2 AND name = $3",
        project_id,
        format,
        name
    )
    .fetch_optional(e)
    .await
}

/// Whether the project holds a package of the format.
pub async fn any(e: impl PgExecutor<'_>, project_id: i64, format: &str) -> Result<bool> {
    sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM packages WHERE project_id = $1 AND format = $2) AS "any!""#, project_id, format)
        .fetch_one(e)
        .await
}

/// A version of a package, as a list says it.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct PackageVersion {
    pub id: i64,
    #[serde(skip)]
    pub package_id: i64,
    pub version: String,
    /// What the package says it is, in a line.
    pub summary: Option<String>,
    /// Yanked: installed only by who asks for this very version.
    pub yanked_at: Option<DateTime<Utc>>,
    pub yanked_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Who published it: a username, theirs too when a job did.
    pub published_by: Option<String>,
    /// The CI job that did.
    pub job_id: Option<i64>,
    pub job_name: Option<String>,
    /// The commit that job ran on.
    pub sha: Option<String>,
    /// Bytes of its files.
    pub size: i64,
}

/// The versions of the project's packages of a format, in no order (the format has its own).
pub async fn versions(e: impl PgExecutor<'_>, project_id: i64, format: &str) -> Result<Vec<PackageVersion>> {
    some_versions(e, project_id, format, None, None).await
}

/// The versions of one package, in no order.
pub async fn versions_of(e: impl PgExecutor<'_>, project_id: i64, package: &Package) -> Result<Vec<PackageVersion>> {
    some_versions(e, project_id, &package.format, Some(package.id), None).await
}

/// One version of a package, as its format compares them.
pub async fn version(e: impl PgExecutor<'_>, project_id: i64, package: &Package, key: &str) -> Result<Option<PackageVersion>> {
    Ok(some_versions(e, project_id, &package.format, Some(package.id), Some(key)).await?.pop())
}

async fn some_versions(
    e: impl PgExecutor<'_>,
    project_id: i64,
    format: &str,
    package: Option<i64>,
    key: Option<&str>,
) -> Result<Vec<PackageVersion>> {
    sqlx::query_as!(
        PackageVersion,
        r#"SELECT v.id, v.package_id, v.version, v.metadata ->> 'summary' AS summary, v.yanked_at, v.yanked_reason, v.created_at,
                  u.username AS "published_by?", b.id AS "job_id?", b.name AS "job_name?", c.sha AS "sha?",
                  (SELECT coalesce(sum(size), 0)::bigint FROM package_files WHERE version_id = v.id) AS "size!"
             FROM packages p JOIN package_versions v ON v.package_id = p.id
             LEFT JOIN users u ON u.id = v.published_by
             LEFT JOIN ci_builds b ON b.id = v.build_id
             LEFT JOIN ci_pipelines c ON c.id = b.pipeline_id
            WHERE p.project_id = $1 AND p.format = $2 AND ($3::bigint IS NULL OR p.id = $3)
              AND ($4::text IS NULL OR v.version_key = $4)"#,
        project_id,
        format,
        package,
        key
    )
    .fetch_all(e)
    .await
}

/// A version an install may pick.
#[derive(Debug, Clone)]
pub struct Offered {
    pub package_id: i64,
    pub name: String,
    pub version: String,
}

/// Those of the project's packages of these names, the yanked left out: in no order.
pub async fn offered(e: impl PgExecutor<'_>, project_id: i64, format: &str, names: &[String]) -> Result<Vec<Offered>> {
    sqlx::query_as!(
        Offered,
        "SELECT p.id AS package_id, p.name, v.version FROM packages p JOIN package_versions v ON v.package_id = p.id
          WHERE p.project_id = $1 AND p.format = $2 AND p.name = ANY($3) AND v.yanked_at IS NULL",
        project_id,
        format,
        names
    )
    .fetch_all(e)
    .await
}

/// What a version says of itself.
#[derive(Debug, Clone)]
pub struct Described {
    pub metadata: Value,
    pub readme: Option<String>,
    pub readme_type: Option<String>,
}

pub async fn described(e: impl PgExecutor<'_>, version_id: i64) -> Result<Option<Described>> {
    sqlx::query_as!(Described, "SELECT metadata, readme, readme_type FROM package_versions WHERE id = $1", version_id)
        .fetch_optional(e)
        .await
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct PackageFile {
    pub id: i64,
    pub name: String,
    pub size: i64,
    pub sha256: String,
    #[serde(skip)]
    pub requires_python: Option<String>,
    #[serde(skip)]
    pub metadata_sha256: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(skip)]
    pub version: String,
    #[serde(skip)]
    pub yanked: bool,
    #[serde(skip)]
    pub yanked_reason: Option<String>,
}

/// The files of a package, or of one of its versions, by name.
pub async fn files(e: impl PgExecutor<'_>, package_id: i64, version_id: Option<i64>) -> Result<Vec<PackageFile>> {
    sqlx::query_as!(
        PackageFile,
        r#"SELECT f.id, f.name, f.size, f.sha256, f.requires_python, f.metadata_sha256, f.created_at,
                  v.version, v.yanked_at IS NOT NULL AS "yanked!", v.yanked_reason
             FROM package_versions v JOIN package_files f ON f.version_id = v.id
            WHERE v.package_id = $1 AND ($2::bigint IS NULL OR v.id = $2) ORDER BY f.name"#,
        package_id,
        version_id
    )
    .fetch_all(e)
    .await
}

/// Where a file is, for who downloads it.
#[derive(Debug, Clone)]
pub struct Stored {
    pub name: String,
    pub size: i64,
    pub sha256: String,
    pub blob_key: String,
}

/// A file of the project's by its format and name: a name is used once.
pub async fn stored(e: impl PgExecutor<'_>, project_id: i64, format: &str, name: &str) -> Result<Option<Stored>> {
    sqlx::query_as!(
        Stored,
        "SELECT f.name, f.size, f.sha256, f.blob_key
           FROM package_files f JOIN package_versions v ON v.id = f.version_id JOIN packages p ON p.id = v.package_id
          WHERE f.project_id = $1 AND p.format = $2 AND f.name = $3",
        project_id,
        format,
        name
    )
    .fetch_optional(e)
    .await
}

/// A file of one of the project's packages.
pub async fn stored_by_id(e: impl PgExecutor<'_>, project_id: i64, package_id: i64, file_id: i64) -> Result<Option<Stored>> {
    sqlx::query_as!(
        Stored,
        "SELECT f.name, f.size, f.sha256, f.blob_key FROM package_files f JOIN package_versions v ON v.id = f.version_id
          WHERE f.project_id = $1 AND v.package_id = $2 AND f.id = $3",
        project_id,
        package_id,
        file_id
    )
    .fetch_optional(e)
    .await
}

/// The metadata served apart from a file of this name and sha256.
pub async fn file_metadata(e: impl PgExecutor<'_>, project_id: i64, name: &str, sha256: &str) -> Result<Option<Vec<u8>>> {
    Ok(sqlx::query_scalar!(
        "SELECT metadata FROM package_files WHERE project_id = $1 AND name = $2 AND sha256 = $3",
        project_id,
        name,
        sha256
    )
    .fetch_optional(e)
    .await?
    .flatten())
}

/// A file to publish, and what it says of its package.
pub struct NewFile<'a> {
    pub project_id: i64,
    pub format: &'a str,
    pub package: &'a str,
    pub display_name: &'a str,
    pub version: &'a str,
    pub version_key: &'a str,
    pub described: &'a Described,
    pub name: &'a str,
    pub size: i64,
    pub sha256: &'a str,
    pub blob_key: &'a str,
    pub requires_python: Option<&'a str>,
    pub metadata: Option<&'a [u8]>,
    pub metadata_sha256: Option<&'a str>,
    pub published_by: Option<i64>,
    /// The CI job token that publishes it.
    pub job_token: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Published {
    New,
    /// This very file is there already.
    Same,
    /// The name was used by another file, there or deleted since.
    Taken {
        deleted: bool,
    },
}

/// Add a file, with its package and its version when they are new; in a transaction.
pub async fn publish(c: &mut PgConnection, f: &NewFile<'_>) -> Result<Published> {
    // two uploads of one name wait for each other here
    let named = sqlx::query!(
        "INSERT INTO package_file_names (project_id, format, name) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        f.project_id,
        f.format,
        f.name
    )
    .execute(&mut *c)
    .await?
    .rows_affected()
        > 0;
    if !named {
        return Ok(match stored(&mut *c, f.project_id, f.format, f.name).await? {
            Some(s) if s.sha256 == f.sha256 => Published::Same,
            found => Published::Taken { deleted: found.is_none() },
        });
    }
    let package = sqlx::query_scalar!(
        "INSERT INTO packages (project_id, format, name, display_name) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id, format, name) DO UPDATE SET display_name = EXCLUDED.display_name RETURNING id",
        f.project_id,
        f.format,
        f.package,
        f.display_name
    )
    .fetch_one(&mut *c)
    .await?;
    // the first file of a version describes it
    let made = sqlx::query_scalar!(
        "INSERT INTO package_versions (package_id, version, version_key, metadata, readme, readme_type, published_by, build_id)
         VALUES ($1, $2, $3, $4, $5, $6, (SELECT id FROM users WHERE id = $7), (SELECT build_id FROM ci_job_tokens WHERE id = $8))
         ON CONFLICT (package_id, version_key) DO NOTHING RETURNING id",
        package,
        f.version,
        f.version_key,
        f.described.metadata,
        f.described.readme,
        f.described.readme_type,
        f.published_by,
        f.job_token
    )
    .fetch_optional(&mut *c)
    .await?;
    let version = match made {
        Some(id) => id,
        // kept from a deletion until the file is in
        None => {
            sqlx::query_scalar!(
                "SELECT id FROM package_versions WHERE package_id = $1 AND version_key = $2 FOR KEY SHARE",
                package,
                f.version_key
            )
            .fetch_one(&mut *c)
            .await?
        }
    };
    sqlx::query!(
        "INSERT INTO package_files (version_id, project_id, name, size, sha256, blob_key, requires_python, metadata, metadata_sha256)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        version,
        f.project_id,
        f.name,
        f.size,
        f.sha256,
        f.blob_key,
        f.requires_python,
        f.metadata,
        f.metadata_sha256
    )
    .execute(&mut *c)
    .await?;
    Ok(Published::New)
}

/// Yank a version, or say another reason; false when there is no such version.
pub async fn yank(e: impl PgExecutor<'_>, package_id: i64, version_id: i64, reason: Option<&str>) -> Result<bool> {
    Ok(sqlx::query!(
        "UPDATE package_versions SET yanked_at = coalesce(yanked_at, now()), yanked_reason = $3 WHERE package_id = $1 AND id = $2",
        package_id,
        version_id,
        reason
    )
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

/// False when it was not yanked.
pub async fn unyank(e: impl PgExecutor<'_>, package_id: i64, version_id: i64) -> Result<bool> {
    Ok(sqlx::query!(
        "UPDATE package_versions SET yanked_at = NULL, yanked_reason = NULL WHERE package_id = $1 AND id = $2 AND yanked_at IS NOT NULL",
        package_id,
        version_id
    )
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

/// Delete a version with its files, and its package once it was the last; in a transaction.
pub async fn delete_version(c: &mut PgConnection, package_id: i64, version_id: i64) -> Result<bool> {
    // an upload to the package waits, and makes it again
    sqlx::query!("SELECT id FROM packages WHERE id = $1 FOR UPDATE", package_id).fetch_optional(&mut *c).await?;
    let gone = sqlx::query!("DELETE FROM package_versions WHERE package_id = $1 AND id = $2", package_id, version_id)
        .execute(&mut *c)
        .await?
        .rows_affected()
        > 0;
    sqlx::query!(
        "DELETE FROM packages p WHERE p.id = $1 AND NOT EXISTS (SELECT 1 FROM package_versions WHERE package_id = p.id)",
        package_id
    )
    .execute(&mut *c)
    .await?;
    Ok(gone)
}

/// Delete a package with all its versions.
pub async fn delete(e: impl PgExecutor<'_>, project_id: i64, id: i64) -> Result<bool> {
    Ok(sqlx::query!("DELETE FROM packages WHERE project_id = $1 AND id = $2", project_id, id).execute(e).await?.rows_affected() > 0)
}
