use forgust_db::protected_branches as pb;

use crate::events::Event;
use crate::jobs::RefUpdate;
use crate::state::AppState;

/// Make `branch` the project's default branch (HEAD and the project), and
/// protect it like the one it replaces (`old`) unless a rule covers it already.
pub async fn adopt_default_branch(state: &AppState, project_id: i64, old: Option<&str>, branch: &str) -> anyhow::Result<()> {
    state.storage.set_default_branch(project_id, branch).await?;
    forgust_db::projects::set_default_branch(&state.db, project_id, branch).await?;
    let rules = pb::list(&state.db, project_id).await?;
    let before = old.map(|old| pb::matching(&rules, old)).unwrap_or_default();
    if before.is_empty() || !pb::matching(&rules, branch).is_empty() {
        return Ok(());
    }
    // several rules: what they let together
    let push = pb::least(before.iter().map(|r| r.push_access_level)).unwrap_or(0);
    let merge = pb::least(before.iter().map(|r| r.merge_access_level)).unwrap_or(0);
    let force = before.iter().any(|r| r.allow_force_push);
    let deploy_keys = before.iter().any(|r| r.allow_deploy_keys);
    let id = pb::upsert(&state.db, project_id, branch, push, merge, force, deploy_keys).await?;
    pb::set_code_owner_approval(&state.db, id, before.iter().any(|r| r.code_owner_approval_required)).await?;
    Ok(())
}

/// Follow-up after a push (runs in the worker).
pub async fn after_push(state: &AppState, project_id: i64, updates: &[RefUpdate]) -> anyhow::Result<()> {
    let Some(project) = forgust_db::projects::find(&state.db, project_id).await? else { return Ok(()) };
    forgust_db::projects::touch_activity(&state.db, project_id).await?;

    // First push into an empty repo whose HEAD names a branch that was not
    // pushed: point HEAD (and the project) at the first pushed branch.
    let head = project.default_branch.clone().unwrap_or_default();
    let head_exists = !head.is_empty() && state.storage.resolve(project_id, &format!("refs/heads/{head}")).await?.is_some();
    if !head_exists && let Some(b) = updates.iter().filter(|u| !u.is_delete()).find_map(|u| u.name.strip_prefix("refs/heads/")) {
        adopt_default_branch(state, project_id, project.default_branch.as_deref(), b).await?;
    }

    state.events.publish(Event::Push { project_id, refs: updates.iter().map(|u| u.name.clone()).collect() });
    metrics::counter!("forgust_pushes_total").increment(1);
    Ok(())
}
