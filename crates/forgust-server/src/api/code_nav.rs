//! Code navigation (`code_nav`): where a name in a file is defined.

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;

use super::repo::{commit_of, readable};
use crate::auth::{ClientIp, Viewer};
use crate::code_nav::lookup::{self, Definitions};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Deserialize, utoipa::IntoParams)]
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

/// Where the name at a place of a file is defined, in the project, at the same commit. Search-based: found by name with a
/// parser, closest to the file first; a name that is not one (a keyword, a string, a comment) or a language that is not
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
    let path = q.path.trim_matches('/');
    if path.is_empty() {
        return Err(ApiError::bad("path is required"));
    }
    Ok(Json(lookup::definitions(&state, &p, &commit, path, q.line, q.column).await?))
}
