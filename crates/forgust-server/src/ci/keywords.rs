//! What CI keywords do when a job ends: the resource group passes to
//! the next job, `coverage` is read from the log, `release:` makes the
//! release, `pages:` publishes the site.

use forgust_db::ci::Build;
use forgust_workflows::plan::PlannedRelease;

use crate::auth::Principal;
use crate::state::AppState;

/// A job of a resource group ended (or was canceled): if the group is free,
/// the next one goes (`forgust_db::ci::next_waiting`).
pub async fn release_resource(state: &AppState, build_id: i64) -> anyhow::Result<()> {
    if let Some((project_id, group)) = forgust_db::ci::resource_group_of(&state.db, build_id).await?
        && !forgust_db::ci::resource_busy(&state.db, project_id, &group, 0).await?
        && let Some(next) = forgust_db::ci::next_waiting(&state.db, project_id, &group).await?
    {
        crate::ci::pipeline::start_waiting(state, next.id).await?;
    }
    Ok(())
}

/// Called by `finish_job` once the job's final status is recorded.
pub async fn after_job(state: &AppState, b: &Build, status: &str) {
    if let Err(e) = release_resource(state, b.id).await {
        tracing::warn!(job = b.id, error = %e, "resource group not passed on");
    }
    let Some(planned) = crate::ci::workflows::planned_job(b) else { return };
    if let Some(re) = &planned.coverage
        && (status == "success" || status == "failed")
        && let Err(e) = coverage(state, b.id, re).await
    {
        tracing::warn!(job = b.id, error = %e, "coverage not read");
    }
    if status == "success"
        && let Some(dir) = &planned.pages
        && let Err(e) = crate::pages::deploy(state, b, dir).await
    {
        tracing::warn!(job = b.id, error = %e, "Pages not deployed");
    }
    if status == "success"
        && let Some(r) = &planned.release
        && let Err(e) = release(state, b, r).await
    {
        tracing::warn!(job = b.id, error = %e, "release not created");
    }
}

/// GitLab's `coverage: '/regex/'`: the last match in the log (its last
/// capture group when it has groups) gives the percentage, the first number in it.
pub fn coverage_of(log: &str, pattern: &str) -> Option<f64> {
    let p = pattern.trim();
    let p = p.strip_prefix('/').and_then(|x| x.strip_suffix('/')).unwrap_or(p);
    let re = regex::RegexBuilder::new(p).size_limit(1 << 20).build().ok()?;
    let number = regex::Regex::new(r"\d+(?:\.\d+)?").expect("valid");
    let caps = log.lines().rev().find_map(|l| re.captures(l))?;
    let text = (1..caps.len()).rev().find_map(|i| caps.get(i)).or_else(|| caps.get(0))?.as_str();
    number.find(text).and_then(|n| n.as_str().parse().ok())
}

async fn coverage(state: &AppState, build_id: i64, pattern: &str) -> anyhow::Result<()> {
    let Some(b) = forgust_db::ci::build(&state.db, build_id).await? else { return Ok(()) };
    // the end of the log is where tools print totals
    let from = (b.trace_size - (1 << 20)).max(0);
    let bytes = crate::ci::trace::read(state, &b, from, 1 << 20).await?;
    if let Some(c) = coverage_of(&String::from_utf8_lossy(&bytes), pattern) {
        forgust_db::ci::set_coverage(&state.db, b.id, c.clamp(0.0, 100.0)).await?;
    }
    Ok(())
}

/// `release:`: made by Forgust when the job succeeds (no release-cli in the
/// image needed), as the job's user, its values decided when the pipeline
/// was created; a new tag points at the pipeline's commit unless `ref` says
/// otherwise.
async fn release(state: &AppState, b: &Build, r: &PlannedRelease) -> anyhow::Result<()> {
    let pipeline = forgust_db::ci::pipeline(&state.db, b.pipeline_id).await?.ok_or_else(|| anyhow::anyhow!("pipeline vanished"))?;
    let project = forgust_db::projects::find(&state.db, b.project_id).await?.ok_or_else(|| anyhow::anyhow!("project vanished"))?;
    let user = match b.user_id {
        Some(u) => forgust_db::users::find(&state.db, u).await?,
        None => None,
    };
    let user = user.ok_or_else(|| anyhow::anyhow!("the job has no user"))?;
    if !pipeline.protected {
        let tag = crate::services::edits::tag_name(&r.tag_name).map_err(|e| anyhow::anyhow!("{e}"))?;
        crate::services::releases::refuse_unprotected_job(state, &project, &tag).await.map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    let principal = Principal::User { user, scopes: None };
    let git_ref = r.git_ref.clone().unwrap_or(pipeline.sha);
    let links: Vec<crate::services::releases::NewLink> = r
        .links
        .iter()
        .map(|l| crate::services::releases::NewLink {
            name: l.name.clone(),
            url: l.url.clone(),
            direct_asset_path: l.filepath.clone(),
            link_type: l.link_type.clone(),
        })
        .collect();
    let released_at =
        r.released_at.as_deref().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(|t| t.with_timezone(&chrono::Utc));
    crate::services::releases::create(
        state,
        &principal,
        &project,
        crate::services::releases::NewRelease {
            tag_name: &r.tag_name,
            name: r.name.as_deref(),
            description: r.description.as_deref(),
            git_ref: Some(&git_ref),
            tag_message: r.tag_message.as_deref(),
            released_at,
            links: &links,
        },
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_from_the_last_matching_line() {
        let log = "Coverage: 12%\nrunning\nTOTAL   120   18   85.00%\ndone\n";
        assert_eq!(coverage_of(log, r"/TOTAL.*\s(\d+(?:\.\d+)?)%/"), Some(85.0), "the last group, as GitLab");
        assert_eq!(coverage_of(log, r"/TOTAL.*%/"), Some(120.0), "no group: the first number of the match");
        assert_eq!(coverage_of(log, r"/\d+(?:\.\d+)?%/"), Some(85.0));
        assert_eq!(coverage_of(log, r"/Coverage: \d+%/"), Some(12.0));
        assert_eq!(coverage_of(log, "/nothing/"), None);
    }
}
