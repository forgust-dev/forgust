//! Coverage on merge requests: the lines of the diff, from the coverage
//! reports of the pipeline of the commit it shows (GitLab's test coverage
//! visualization), and the coverage read from job logs against the target
//! branch's.

use axum::Json;
use axum::extract::{Path, Query, State};
use forgust_db::ci as cidb;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::project_for;
use crate::auth::Viewer;
use crate::auth::authz::ProjectAction;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Files of a diff looked up at most.
const MAX_PATHS: usize = 5000;

#[derive(Serialize, ToSchema)]
pub struct FileCoverage {
    /// The file's path in the repository.
    pub path: String,
    /// Line numbers (new side), ascending.
    pub lines: Vec<i32>,
    /// How many times each line ran: 0 is a line not covered.
    pub hits: Vec<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct MrLineCoverage {
    /// The commit the lines are of: the version's head.
    pub sha: Option<String>,
    /// The pipeline of that commit whose jobs reported coverage.
    pub pipeline_iid: Option<i64>,
    /// The changed files that the reports cover.
    pub files: Vec<FileCoverage>,
}

#[derive(Deserialize, IntoParams)]
pub struct CoverageQuery {
    /// A diff version (the latest by default).
    pub version: Option<i32>,
}

/// Covered and uncovered lines of a merge request's changed files, at a version's head, from its pipeline's coverage reports.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests/{iid}/coverage", params(CoverageQuery), responses((status = 200, body = MrLineCoverage)), tag = "merge_requests")]
pub async fn mr_line_coverage(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
    Query(q): Query<CoverageQuery>,
) -> ApiResult<Json<MrLineCoverage>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let m = forgust_db::merge_requests::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    let diffs = forgust_db::merge_requests::diffs(&state.db, m.id).await?;
    let diff = match q.version {
        Some(n) => diffs.into_iter().find(|d| d.version == n).ok_or(ApiError::NotFound)?,
        None => match diffs.into_iter().max_by_key(|d| d.version) {
            Some(d) => d,
            None => return Ok(Json(MrLineCoverage { sha: None, pipeline_iid: None, files: vec![] })),
        },
    };
    let mut out = MrLineCoverage { sha: Some(diff.head_sha.clone()), pipeline_iid: None, files: vec![] };
    // the lines are the commit's: another commit's report would mark other lines
    let Some(pipeline_id) = cidb::pipeline_with_coverage_report(&state.db, p.id, &diff.head_sha).await? else { return Ok(Json(out)) };
    out.pipeline_iid = cidb::pipeline(&state.db, pipeline_id).await?.map(|pl| pl.iid);
    let mut paths = state.storage.changed_paths(p.id, None, &diff.base_sha, &diff.head_sha).await?;
    paths.truncate(MAX_PATHS);
    let rows = cidb::coverage_files(&state.db, pipeline_id, &paths).await?;
    out.files = crate::ci::coverage::merge(rows)
        .into_iter()
        .map(|(path, lines)| {
            let (lines, hits) = lines.into_iter().unzip();
            FileCoverage { path, lines, hits }
        })
        .collect();
    Ok(Json(out))
}

#[derive(Serialize, ToSchema)]
pub struct CoverageAt {
    pub pipeline_iid: i64,
    /// The average of the pipeline's jobs that read a coverage from their log (`coverage:`).
    pub coverage: f64,
}

#[derive(Serialize, ToSchema)]
pub struct MrCoverageChange {
    /// The newest pipeline of the merge request's head with a coverage.
    pub head: Option<CoverageAt>,
    /// The target branch's newest finished pipeline with a coverage.
    pub base: Option<CoverageAt>,
}

/// A merge request's coverage (from its jobs' logs) against its target branch's.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests/{iid}/coverage_change", responses((status = 200, body = MrCoverageChange)), tag = "merge_requests")]
pub async fn mr_coverage_change(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<MrCoverageChange>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let m = forgust_db::merge_requests::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    let at = |c: cidb::PipelineCoverage| CoverageAt { pipeline_iid: c.iid, coverage: c.coverage };
    let Some(sha) = forgust_db::merge_requests::latest_diff(&state.db, m.id).await?.map(|d| d.head_sha) else {
        return Ok(Json(MrCoverageChange { head: None, base: None }));
    };
    let Some(head) = cidb::pipeline_coverage(&state.db, p.id, Some(&sha), None).await? else {
        return Ok(Json(MrCoverageChange { head: None, base: None }));
    };
    let base = cidb::pipeline_coverage(&state.db, p.id, None, Some(&m.target_branch)).await?.filter(|b| b.id != head.id);
    Ok(Json(MrCoverageChange { head: Some(at(head)), base: base.map(at) }))
}
