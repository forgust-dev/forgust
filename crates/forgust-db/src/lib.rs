//! Data access, grouped per domain (ADR-0005). Every query is compile-time checked
//! with `sqlx::query!`; no SQL lives in HTTP handlers.

#![forbid(unsafe_code)]

pub mod admin;
pub mod ai_review;
pub mod analytics;
pub mod analytics_ci;
pub mod analytics_people;
pub mod audit;
pub mod authz;
pub mod awards;
pub mod bot;
pub mod ci;
pub mod ci_actions;
pub mod ci_caches;
pub mod ci_job_leases;
pub mod ci_variables;
pub mod code_nav;
pub mod code_search;
pub mod commit_signing_keys;
pub mod contributions;
pub mod data_keys;
pub mod environments;
pub mod gpg_keys;
pub mod imports;
pub mod install;
pub mod issues;
pub mod lfs;
pub mod lfs_locks;
pub mod links;
pub mod maintenance;
pub mod mcp;
pub mod members;
pub mod merge_requests;
pub mod merge_trains;
pub mod milestones;
pub mod mirrors;
pub mod namespaces;
pub mod notifications;
pub mod oauth;
pub mod packages;
pub mod pages;
pub mod people;
pub mod project_metrics;
pub mod project_mirrors;
pub mod projects;
pub mod protected_branches;
pub mod push_rules;
pub mod quotas;
pub mod recovery_codes;
pub mod registry;
pub mod releases;
pub mod renovate;
pub mod routes;
pub mod search;
pub mod security;
pub mod sessions;
pub mod settings;
pub mod smart_view;
pub mod ssh_keys;
pub mod stars;
pub mod todos;
pub mod tokens;
pub mod user_emails;
pub mod users;
pub mod webauthn;
pub mod webhooks;

pub use sqlx::{PgConnection, PgPool, Postgres, Transaction};

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Runs the migrations, one server at a time.
///
/// The others ask for the lock again and again rather than wait in the
/// query, as sqlx's own lock does: `CREATE INDEX CONCURRENTLY` waits for
/// every running query, so the two would wait for each other.
pub async fn migrate(pool: &PgPool) -> std::result::Result<(), sqlx::migrate::MigrateError> {
    // a connection of its own: closing it gives the lock back, whatever happened
    let mut conn = pool.acquire().await?.detach();
    let database: String = sqlx::query_scalar("SELECT current_database()::text").fetch_one(&mut conn).await?;
    let mut waits = false;
    while !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock($1)").bind(migration_lock(&database)).fetch_one(&mut conn).await? {
        if !waits {
            tracing::info!("another server is running the database migrations: waiting for it");
            waits = true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    let mut migrator = sqlx::migrate::Migrator::with_migrations(MIGRATOR.iter().cloned().collect());
    migrator.set_locking(false);
    let done = async {
        rebuild_invalid_indexes(&mut conn).await?;
        migrator.run(&mut conn).await
    }
    .await;
    let _ = sqlx::Connection::close(conn).await;
    done
}

/// The key of sqlx's own migration lock: `sqlx migrate run` and the servers
/// of earlier versions take that one.
fn migration_lock(database: &str) -> i64 {
    0x3d32ad9e * i64::from(crc::Crc::<u32>::new(&crc::CRC_32_ISO_HDLC).checksum(database.as_bytes()))
}

/// A `CREATE INDEX CONCURRENTLY` that was cut short leaves its index there,
/// which no query uses, and the migration's `IF NOT EXISTS` then takes it for
/// a built one: such an index is built again, in place, so that it is still
/// found if this too is cut short.
async fn rebuild_invalid_indexes(conn: &mut PgConnection) -> Result<()> {
    let invalid: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_index i
           JOIN pg_class c ON c.oid = i.indexrelid
           JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE NOT i.indisvalid AND n.nspname = current_schema()
            AND NOT EXISTS (SELECT 1 FROM pg_stat_progress_create_index p WHERE p.index_relid = i.indexrelid)",
    )
    .fetch_all(&mut *conn)
    .await?;
    for name in invalid {
        // a rebuild cut short leaves its copy, under the index's name and a suffix
        let (index, copy) = match name.split_once("_ccnew").or_else(|| name.split_once("_ccold")) {
            Some((index, _)) => (index, true),
            None => (name.as_str(), false),
        };
        // only the migrations' own, so a name that needs no quotes
        let create = format!("CREATE INDEX CONCURRENTLY IF NOT EXISTS {index} ON ");
        if !MIGRATOR.iter().any(|m| m.no_tx && m.sql.as_str().contains(&create)) {
            continue;
        }
        let sql = if copy {
            "DROP INDEX CONCURRENTLY IF EXISTS "
        } else {
            tracing::warn!(index = name, "the build of this index was cut short: building it again");
            "REINDEX INDEX CONCURRENTLY "
        };
        sqlx::QueryBuilder::<Postgres>::new(sql).push(&name).build().execute(&mut *conn).await?;
    }
    Ok(())
}

pub type Result<T> = std::result::Result<T, sqlx::Error>;

/// The PostgreSQL major versions Forgust runs on (and backs up: the image's pg_dump is the
/// newest's).
pub const POSTGRES_MAJORS: std::ops::RangeInclusive<i32> = 17..=19;

/// The server's PostgreSQL major version.
pub async fn postgres_major(e: impl sqlx::PgExecutor<'_>) -> Result<i32> {
    sqlx::query_scalar!(r#"SELECT current_setting('server_version_num')::int / 10000 AS "major!""#).fetch_one(e).await
}

/// `(id, value)` rows grouped by id, in order (labels or people per issue / MR).
pub fn group_by_id<T>(rows: Vec<(i64, T)>) -> std::collections::HashMap<i64, Vec<T>> {
    let mut out: std::collections::HashMap<i64, Vec<T>> = std::collections::HashMap::new();
    for (id, v) in rows {
        out.entry(id).or_default().push(v);
    }
    out
}

/// `s` for `LIKE ... ESCAPE '\'`: its `%`, `_` and `\` match themselves.
pub fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub mod access {
    pub const NONE: i16 = 0;
    pub const GUEST: i16 = 10;
    pub const REPORTER: i16 = 20;
    pub const DEVELOPER: i16 = 30;
    pub const MAINTAINER: i16 = 40;
    pub const OWNER: i16 = 50;

    pub fn name(level: i16) -> &'static str {
        match level {
            10 => "guest",
            20 => "reporter",
            30 => "developer",
            40 => "maintainer",
            50 => "owner",
            _ => "none",
        }
    }

    pub fn parse(s: &str) -> Option<i16> {
        Some(match s {
            "guest" => GUEST,
            "reporter" => REPORTER,
            "developer" => DEVELOPER,
            "maintainer" => MAINTAINER,
            "owner" => OWNER,
            _ => return None,
        })
    }
}

pub mod visibility {
    pub const PRIVATE: i16 = 0;
    pub const INTERNAL: i16 = 10;
    pub const PUBLIC: i16 = 20;

    pub fn name(v: i16) -> &'static str {
        match v {
            20 => "public",
            10 => "internal",
            _ => "private",
        }
    }

    pub fn parse(s: &str) -> Option<i16> {
        Some(match s {
            "private" => PRIVATE,
            "internal" => INTERNAL,
            "public" => PUBLIC,
            _ => return None,
        })
    }
}

/// True when the error is a unique-constraint violation.
/// The row a new one points to is gone (deleted meanwhile).
pub fn is_foreign_key_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(d) if d.code().as_deref() == Some("23503"))
}

pub fn is_unique_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(d) if d.code().as_deref() == Some("23505"))
}
