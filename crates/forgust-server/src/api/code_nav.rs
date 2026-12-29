//! Code navigation (`code_nav`): where a name in a file is defined, and where
//! it is used.

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;

use super::repo::{commit_of, readable};
use crate::auth::{ClientIp, Viewer};
use crate::code_nav::exact::{self, References};
use crate::code_nav::lookup::{self, Definitions};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DefinitionsQuery {
    /// Branch, tag or commit; the default branch without one.
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,
    /// The file the name is in.
    pub path: String,
    /// The name's line, from 1.
    pub line: usize,
    /// A character of the name in its line, from 0, in UTF-16 units (as a browser counts).
    pub column: usize,
}

/// Where the name at a place of a file is defined, in the project, at the same commit. Exact when a SCIP index uploaded by
/// CI (`artifacts:reports:scip`) covers the file as it is at that commit (the commit's index, or that of an ancestor the
/// file has not changed since), with the symbol's signature and documentation. Otherwise search-based: found by name with
/// a parser, closest to the file first; a name that is not one (a keyword, a string, a comment) or a language that is not
/// supported gives no name.
#[utoipa::path(get, path = "/api/v1/projects/{id}/code_nav/definitions", params(DefinitionsQuery), responses((status = 200, body = Definitions)), tag = "repository")]
pub async fn definitions(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<DefinitionsQuery>,
) -> ApiResult<Json<Definitions>> {
    // reads and parses up to 40 files: counted as code search is
    crate::auth::heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let (_, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let (path, line) = q.place()?;
    Ok(Json(lookup::definitions(&state, &p, &commit, path, line, q.column).await?))
}

impl DefinitionsQuery {
    /// The file, and the line from 0.
    fn place(&self) -> ApiResult<(&str, usize)> {
        let path = self.path.trim_matches('/');
        if path.is_empty() {
            return Err(ApiError::bad("path is required"));
        }
        let line = self.line.checked_sub(1).ok_or_else(|| ApiError::bad("line counts from 1"))?;
        Ok((path, line))
    }
}

/// Where the symbol at a place of a file is used, from the SCIP index that covers the file (as for its definitions): the
/// file first, then by path and line; 500 at most. Without such an index, the answer is `search` and lists nothing: code
/// search finds the name instead.
#[utoipa::path(get, path = "/api/v1/projects/{id}/code_nav/references", params(DefinitionsQuery), responses((status = 200, body = References)), tag = "repository")]
pub async fn references(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<DefinitionsQuery>,
) -> ApiResult<Json<References>> {
    // reads up to 100 files
    crate::auth::heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let (_, commit) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let (path, line) = q.place()?;
    Ok(Json(exact::references(&state, &p, &commit, path, line, q.column).await?))
}
