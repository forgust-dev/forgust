//! Environments and deployments: a job with `environment:` deploys to
//! it (`action: start`, the default) or stops it (`action: stop`); the
//! deployment follows the job's status. Protected environments say who may
//! deploy; `auto_stop_in` stops an environment later through its `on_stop` job.

use anyhow::Context as _;
use forgust_db::ci::Build;
use forgust_db::environments as edb;
use forgust_db::projects::Project;
use forgust_workflows::plan::PlannedEnvironment as EnvSpec;
use sha2::Digest;
use sqlx::PgConnection;

use crate::ci::pipeline::Turn;
use crate::state::AppState;

/// GitLab's `CI_ENVIRONMENT_SLUG`: lower case, DNS-safe, at most 24
/// characters, starting with a letter; a short hash keeps altered names apart.
pub fn slug(name: &str) -> String {
    let mut s: String = name.to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    let mut s = s.trim_matches('-').to_string();
    if !s.starts_with(|c: char| c.is_ascii_lowercase()) {
        s.insert_str(0, "env-");
    }
    if s == name && s.len() <= 24 {
        return s;
    }
    let hash = hex::encode(sha2::Sha256::digest(name.as_bytes()));
    s.truncate(17);
    format!("{}-{}", s.trim_end_matches('-'), &hash[..6])
}

/// GitLab's guess when `deployment_tier` is not set.
pub fn tier_of(env: &EnvSpec) -> String {
    if let Some(t) = &env.deployment_tier {
        return t.clone();
    }
    let n = env.name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["prod", "live"]) {
        "production"
    } else if has(&["stag", "model", "demo"]) {
        "staging"
    } else if has(&["test", "tst", "int", "qa", "acc"]) {
        "testing"
    } else if has(&["dev", "review", "trunk"]) {
        "development"
    } else {
        "other"
    }
    .into()
}

/// A job's `environment:` (read alone: job lists ask it of every job).
pub fn env_of(b: &Build) -> Option<EnvSpec> {
    crate::ci::workflows::planned_field(b, "environment").and_then(|v| serde::Deserialize::deserialize(v).ok())
}

/// What a job that deploys gets: its
/// environment's variables, and its `id_tokens` (OIDC tokens, masked).
pub struct Deploys<'a> {
    pub project: &'a Project,
    pub pipeline: &'a forgust_db::ci::Pipeline,
    pub build: &'a Build,
    pub user: Option<&'a forgust_db::users::User>,
    pub runner_id: i64,
    pub environment: Option<&'a EnvSpec>,
    /// Variable name, audiences.
    pub id_tokens: &'a [(String, Vec<String>)],
    /// What it reads from the secret storage.
    pub secrets: Vec<crate::ci::secrets::Wanted>,
}

/// What a job gets from [`Deploys::variables`].
pub struct Given {
    pub variables: Vec<crate::ci::variables::Var>,
    pub secrets: Vec<crate::ci::variables::Var>,
}

impl Deploys<'_> {
    pub async fn variables(&self, state: &AppState) -> anyhow::Result<Given> {
        use crate::ci::variables::Var;
        let mut out = Vec::new();
        let mut environment = None;
        if let Some(env) = self.environment {
            let tier = tier_of(env);
            let protected = edb::protected(&state.db, self.project.id).await?.iter().any(|r| r.matches(&env.name));
            out.extend([
                Var::new("CI_ENVIRONMENT_NAME", env.name.clone()),
                Var::new("CI_ENVIRONMENT_SLUG", slug(&env.name)),
                Var::new("CI_ENVIRONMENT_ACTION", env.action.clone()),
                Var::new("CI_ENVIRONMENT_TIER", tier.clone()),
            ]);
            if let Some(url) = &env.url {
                out.push(Var::new("CI_ENVIRONMENT_URL", url.clone()));
            }
            environment = Some((env.name.clone(), tier, protected));
        }
        let namespace_path = self.project.full_path.rsplit_once('/').map(|(n, _)| n.to_string()).unwrap_or_default();
        let facts = crate::ci::oidc::JobFacts {
            project: self.project,
            namespace_path: &namespace_path,
            user: self.user,
            pipeline: self.pipeline,
            job_id: self.build.id,
            runner_id: self.runner_id,
            environment: environment.as_ref().map(|(n, t, p)| (n.as_str(), t.as_str(), *p)),
            timeout_secs: i64::from(self.build.timeout_secs),
        };
        let (tokens, secrets) = tokio::try_join!(
            crate::ci::oidc::tokens(state, &facts, self.id_tokens),
            crate::ci::secrets::read(state, &facts, &self.secrets),
        )?;
        out.extend(tokens.into_iter().map(|(key, value)| Var { key, value, masked: true, file: false }));
        Ok(Given { variables: out, secrets })
    }
}

/// A job with `environment:` was created: the environment exists from now
/// on, and a deploying job gets its deployment.
#[expect(clippy::too_many_arguments)]
pub async fn on_job_created(
    tx: &mut PgConnection,
    project: &Project,
    build_id: i64,
    env: &EnvSpec,
    git_ref: &str,
    tag: bool,
    sha: &str,
    user_id: Option<i64>,
) -> anyhow::Result<()> {
    if env.action == "stop" || env.action == "access" || env.action == "verify" {
        return Ok(());
    }
    let e = edb::ensure(&mut *tx, project.id, &env.name, &slug(&env.name), &tier_of(env)).await?;
    if env.action == "start" {
        let iid = forgust_db::merge_requests::next_iid(&mut *tx, project.id, "deployments").await?;
        edb::create_deployment(
            &mut *tx,
            edb::NewDeployment { project_id: project.id, iid, environment_id: e.id, build_id, git_ref, tag, sha, user_id },
        )
        .await?;
    }
    Ok(())
}

/// A job changed status: its deployment follows; a stop job that succeeded
/// stops its environment.
pub async fn on_job_status(state: &AppState, b: &Build, status: &str) -> anyhow::Result<()> {
    let Some(env) = env_of(b) else { return Ok(()) };
    match env.action.as_str() {
        "start" => {
            let Some(d) = edb::of_build(&state.db, b.id).await? else { return Ok(()) };
            let dstatus = match status {
                "running" => "running",
                "success" => "success",
                "failed" => "failed",
                "canceled" => "canceled",
                "skipped" => "skipped",
                "manual" | "scheduled" | "waiting_for_resource" => "blocked",
                _ => return Ok(()),
            };
            edb::set_deployment_status(&state.db, d.id, dstatus).await?;
            if status == "success" {
                let stop_build = match &env.on_stop {
                    Some(name) => forgust_db::ci::builds_of_pipeline(&state.db, b.pipeline_id)
                        .await?
                        .into_iter()
                        // a workflow's `on-stop` names the job by its key (its name
                        // may be another, or have a matrix's values)
                        .filter(|x| {
                            !x.retried && crate::ci::workflows::planned_field(x, "key").and_then(|k| k.as_str()) == Some(name.as_str())
                        })
                        .map(|x| x.id)
                        .next_back(),
                    None => None,
                };
                let auto_stop_at = env
                    .auto_stop_in
                    .as_deref()
                    .and_then(crate::ci::pipeline::parse_duration)
                    .map(|s| chrono::Utc::now() + chrono::Duration::seconds(s));
                // a link people click: http(s) only (not `javascript:` or `data:`)
                let url = env.url.as_deref().filter(|u| {
                    let l = u.trim().to_ascii_lowercase();
                    l.starts_with("https://") || l.starts_with("http://")
                });
                edb::deployed(&state.db, d.environment_id, url, stop_build, auto_stop_at).await?;
            }
        }
        "stop" if status == "success" => {
            if let Some(e) = edb::by_name(&state.db, b.project_id, &env.name).await? {
                edb::set_state(&state.db, e.id, "stopped").await?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Whether the job's user may deploy to its environment (protected
/// environments; admins always may).
pub async fn may_deploy(state: &AppState, b: &Build) -> anyhow::Result<bool> {
    let Some(env) = env_of(b) else { return Ok(true) };
    let rules = edb::protected(&state.db, b.project_id).await?;
    if !rules.iter().any(|r| r.matches(&env.name)) {
        return Ok(true);
    }
    let Some(user_id) = b.user_id else { return Ok(false) };
    let Some(user) = forgust_db::users::find(&state.db, user_id).await? else { return Ok(false) };
    if user.is_admin {
        return Ok(true);
    }
    let level = forgust_db::authz::project_level(&state.db, user.id, b.project_id).await?.unwrap_or(0);
    Ok(may_deploy_to(&rules, &env.name, level))
}

/// A job was let run ([`may_deploy`]): audited when its environment is protected and an
/// administrator's rights alone let its user deploy there.
pub async fn deploys(state: &AppState, b: &Build) -> anyhow::Result<()> {
    let (Some(env), Some(user_id)) = (env_of(b), b.user_id) else { return Ok(()) };
    let rules = edb::protected(&state.db, b.project_id).await?;
    if !rules.iter().any(|r| r.matches(&env.name)) {
        return Ok(());
    }
    let Some(user) = forgust_db::users::find(&state.db, user_id).await? else { return Ok(()) };
    let principal = crate::auth::Principal::User { user, scopes: None };
    crate::auth::authz::past_rule(state, &principal, b.project_id, "Deploy", |own| may_deploy_to(&rules, &env.name, own)).await;
    Ok(())
}

/// Whether a role may deploy to an environment (and stop it), by the rules that match it.
pub fn may_deploy_to(rules: &[edb::ProtectedEnvironment], name: &str, level: i16) -> bool {
    rules.iter().filter(|r| r.matches(name)).all(|r| level >= r.deploy_access_level)
}

/// Stop an environment: run its `on_stop` job (as `user_id`) at once, or mark
/// it stopped when it has none.
pub async fn stop(state: &AppState, project_id: i64, env_id: i64, user_id: Option<i64>) -> anyhow::Result<()> {
    let env = edb::find(&state.db, project_id, env_id).await?.context("environment vanished")?;
    if env.state == "stopped" {
        return Ok(());
    }
    if let Some(stop_id) = env.stop_build_id
        && let Some(b) = forgust_db::ci::build(&state.db, stop_id).await?
    {
        match b.status.as_str() {
            "manual" => {
                edb::set_state(&state.db, env.id, "stopping").await?;
                return crate::ci::pipeline::play_job(state, &b, user_id, Turn::Now).await;
            }
            s if crate::ci::pipeline::is_complete(s) => {
                edb::set_state(&state.db, env.id, "stopping").await?;
                crate::ci::pipeline::retry_job(state, &b, user_id, Turn::Now).await?;
                return Ok(());
            }
            _ => {}
        }
    }
    edb::set_state(&state.db, env.id, "stopped").await?;
    Ok(())
}

/// Environments whose `auto_stop_in` has passed.
pub async fn sweep(state: &AppState) -> anyhow::Result<()> {
    for (project_id, id) in edb::due_auto_stop(&state.db).await? {
        if let Err(e) = stop(state, project_id, id, None).await {
            tracing::warn!(project_id, environment = id, error = %e, "environment not stopped");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_tiers() {
        assert_eq!(slug("production"), "production");
        assert_eq!(slug("review/feature-x"), format!("review-feature-x-{}", &hex::encode(sha2::Sha256::digest(b"review/feature-x"))[..6]));
        assert!(slug("Review/A Very Long Branch Name Indeed").len() <= 24);
        assert!(slug("123").starts_with("env-"));
        let env = |n: &str| EnvSpec { name: n.into(), action: "start".into(), ..Default::default() };
        assert_eq!(tier_of(&env("production")), "production");
        assert_eq!(tier_of(&env("review/x")), "development");
        assert_eq!(tier_of(&env("staging")), "staging");
        assert_eq!(tier_of(&env("box")), "other");
    }
}
