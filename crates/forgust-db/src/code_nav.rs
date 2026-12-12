//! Code navigation from CI: the SCIP indexes jobs upload (`scip` reports),
//! one per project and commit.

use sqlx::{PgConnection, PgExecutor};

use crate::Result;

/// Commits whose readable indexes a project keeps, newest first (and its default
/// branch's newest), and indexes that could not be read; older ones are deleted
/// when a new one comes.
pub const KEPT_PER_PROJECT: i64 = 20;

#[derive(Debug, Clone)]
pub struct CodeNavIndex {
    pub id: i64,
    pub commit_sha: String,
    pub tool: String,
    pub partial: bool,
    /// The pipeline that made it: its number in the project.
    pub pipeline_iid: i64,
}

/// A file of an index: its occurrences, encoded by `code_nav::scip`.
#[derive(Debug, Clone)]
pub struct CodeNavDocument {
    pub path: String,
    /// How its columns count: 1 UTF-8 bytes, 2 UTF-16 units, 3 characters.
    pub encoding: i16,
    pub occurrences: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct CodeNavSymbol {
    pub id: i32,
    pub symbol: String,
    pub kind: i32,
    pub signature: String,
    pub documentation: String,
    pub def_path: Option<String>,
    /// From 0.
    pub def_line: Option<i32>,
    pub files: Vec<String>,
}

/// The project's readable indexes (of `KEPT_PER_PROJECT` commits, and its
/// default branch's newest), newest first.
pub async fn indexes(e: impl PgExecutor<'_>, project_id: i64) -> Result<Vec<CodeNavIndex>> {
    sqlx::query_as!(
        CodeNavIndex,
        r#"SELECT i.id, i.commit_sha, i.tool, i.partial, p.iid AS pipeline_iid
             FROM code_nav_indexes i
             JOIN ci_builds b ON b.id = i.build_id
             JOIN ci_pipelines p ON p.id = b.pipeline_id
            WHERE i.project_id = $1 AND i.error IS NULL
            ORDER BY i.created_at DESC, i.id DESC"#,
        project_id
    )
    .fetch_all(e)
    .await
}

/// A job's index of a commit, its documents and symbols to follow, then
/// `finish`. A readable one replaces what the same job (by name) indexed of
/// that commit before; one that cannot be read (`readable` false) replaces
/// nothing but an earlier read of the same build.
pub async fn begin(
    conn: &mut PgConnection,
    project_id: i64,
    commit_sha: &str,
    build_id: i64,
    artifact_id: i64,
    tool: &str,
    readable: bool,
) -> Result<i64> {
    sqlx::query!(
        "DELETE FROM code_nav_indexes i WHERE i.build_id = $3
             OR ($4 AND i.project_id = $1 AND i.commit_sha = $2
                 AND EXISTS (SELECT 1 FROM ci_builds old, ci_builds new
                              WHERE old.id = i.build_id AND new.id = $3 AND old.name = new.name))",
        project_id,
        commit_sha,
        build_id,
        readable
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query_scalar!(
        "INSERT INTO code_nav_indexes (project_id, commit_sha, build_id, artifact_id, tool) VALUES ($1, $2, $3, $4, $5) RETURNING id",
        project_id,
        commit_sha,
        build_id,
        artifact_id,
        tool
    )
    .fetch_one(&mut *conn)
    .await
}

pub async fn add_documents(conn: &mut PgConnection, index_id: i64, docs: &[CodeNavDocument]) -> Result<()> {
    // 4 binds each, well under Postgres's 65,535
    for chunk in docs.chunks(1000) {
        sqlx::QueryBuilder::new("INSERT INTO code_nav_documents (index_id, path, encoding, occurrences) ")
            .push_values(chunk, |mut row, d| {
                row.push_bind(index_id).push_bind(&d.path).push_bind(d.encoding).push_bind(&d.occurrences);
            })
            .build()
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

pub async fn add_symbols(conn: &mut PgConnection, index_id: i64, symbols: &[CodeNavSymbol]) -> Result<()> {
    // 9 binds each
    for chunk in symbols.chunks(2000) {
        sqlx::QueryBuilder::new(
            "INSERT INTO code_nav_symbols (index_id, id, symbol, kind, signature, documentation, def_path, def_line, files) ",
        )
        .push_values(chunk, |mut row, s| {
            row.push_bind(index_id)
                .push_bind(s.id)
                .push_bind(&s.symbol)
                .push_bind(s.kind)
                .push_bind(&s.signature)
                .push_bind(&s.documentation)
                .push_bind(&s.def_path)
                .push_bind(s.def_line)
                .push_bind(&s.files);
        })
        .build()
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// The index is complete: whether it was cut, why it could not be read.
pub async fn finish(conn: &mut PgConnection, index_id: i64, partial: bool, error: Option<&str>) -> Result<()> {
    sqlx::query!("UPDATE code_nav_indexes SET partial = $2, error = $3 WHERE id = $1", index_id, partial, error)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Keep the readable indexes of the project's newest indexed commits, and of
/// its default branch's newest one (many merge requests indexed since must not
/// take it), and the newest that could not be read, apart: those never push a
/// good one out.
pub async fn prune(conn: &mut PgConnection, project_id: i64) -> Result<u64> {
    Ok(sqlx::query!(
        r#"DELETE FROM code_nav_indexes i WHERE i.project_id = $1 AND CASE
             WHEN i.error IS NULL THEN i.commit_sha NOT IN (
                 (SELECT commit_sha FROM code_nav_indexes WHERE project_id = $1 AND error IS NULL
                   GROUP BY commit_sha ORDER BY max(created_at) DESC LIMIT $2)
                 UNION ALL
                 (SELECT k.commit_sha FROM code_nav_indexes k
                    JOIN ci_builds b ON b.id = k.build_id
                    JOIN ci_pipelines p ON p.id = b.pipeline_id
                    JOIN projects pr ON pr.id = k.project_id
                   WHERE k.project_id = $1 AND k.error IS NULL AND NOT p.tag AND p.merge_request_id IS NULL
                     AND p.ref = pr.default_branch
                   ORDER BY k.created_at DESC, k.id DESC LIMIT 1))
             ELSE i.id NOT IN (SELECT id FROM code_nav_indexes WHERE project_id = $1 AND error IS NOT NULL
                                ORDER BY created_at DESC, id DESC LIMIT $2)
           END"#,
        project_id,
        KEPT_PER_PROJECT
    )
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// A file in the first of `index_ids` (newest first) that holds it, and that index.
pub async fn document(e: impl PgExecutor<'_>, index_ids: &[i64], path: &str) -> Result<Option<(i64, CodeNavDocument)>> {
    Ok(sqlx::query!(
        "SELECT index_id, path, encoding, occurrences FROM code_nav_documents
          WHERE index_id = ANY($1) AND path = $2 ORDER BY array_position($1, index_id) LIMIT 1",
        index_ids,
        path
    )
    .fetch_optional(e)
    .await?
    .map(|r| (r.index_id, CodeNavDocument { path: r.path, encoding: r.encoding, occurrences: r.occurrences })))
}

pub async fn documents(e: impl PgExecutor<'_>, index_id: i64, paths: &[String]) -> Result<Vec<CodeNavDocument>> {
    sqlx::query_as!(
        CodeNavDocument,
        "SELECT path, encoding, occurrences FROM code_nav_documents WHERE index_id = $1 AND path = ANY($2) ORDER BY path",
        index_id,
        paths
    )
    .fetch_all(e)
    .await
}

pub async fn symbol(e: impl PgExecutor<'_>, index_id: i64, id: i32) -> Result<Option<CodeNavSymbol>> {
    sqlx::query_as!(
        CodeNavSymbol,
        "SELECT id, symbol, kind, signature, documentation, def_path, def_line, files
           FROM code_nav_symbols WHERE index_id = $1 AND id = $2",
        index_id,
        id
    )
    .fetch_optional(e)
    .await
}
