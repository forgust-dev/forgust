//! What jobs read from the secret storage (ADR-0033): a workflow's `secrets:` and the CI
//! variables that are references. The server reads them as it hands out the job,
//! signed in as the job (its ID token), so the secret storage's roles decide who reads what.

use std::collections::BTreeMap;

use forgust_workflows::PlannedJob;

use crate::ci::oidc::JobFacts;
use crate::ci::variables::Var;
use crate::ci::workflows::JobProblem;
use crate::secret_storage::{SecretRef, SecretStorageError};
use crate::state::AppState;

/// A variable whose value is in the secret storage.
#[derive(Debug)]
pub struct Wanted {
    pub name: String,
    /// `mount/path#field`
    pub reference: String,
    /// None: `secret_storage.ci_role`.
    pub role: Option<String>,
    pub file: bool,
}

/// What a planned job's `secrets:` asks for.
pub fn of_job(job: &PlannedJob) -> Vec<Wanted> {
    let wanted = |s: &forgust_workflows::model::SecretSpec| Wanted {
        name: s.name.clone(),
        reference: format!("{}#{}", s.path, s.field),
        role: s.role.clone(),
        file: false,
    };
    job.secrets.iter().map(wanted).collect()
}

/// Why jobs can't read a reference on this instance.
#[derive(Debug, thiserror::Error)]
pub enum Problem {
    #[error("this instance has no secret storage (`[secret_storage]` in its configuration)")]
    NoSecretStorage,
    #[error("jobs can't sign in to the secret storage here (`secret_storage.ci_auth_mount` is empty)")]
    NoMount,
    #[error("no role to sign in to the secret storage with: the instance has no default (`secret_storage.ci_role`)")]
    NoRole,
    #[error("`{0}`: {1}")]
    Reference(String, &'static str),
}

/// The role a job signs in with: the one it names or the default.
fn role_of<'a>(state: &'a AppState, role: Option<&'a str>) -> Result<&'a str, Problem> {
    let cfg = state.secret_storage.as_ref().ok_or(Problem::NoSecretStorage)?.config();
    if !cfg.takes_id_tokens() {
        return Err(Problem::NoMount);
    }
    role.or(cfg.default_job_role()).ok_or(Problem::NoRole)
}

/// Whether CI variables, which name no role, can be references.
pub fn variables_can_refer(state: &AppState) -> bool {
    role_of(state, None).is_ok()
}

/// Where a reference is, and the role to read it with.
pub fn target<'a>(state: &'a AppState, reference: &str, role: Option<&'a str>) -> Result<(&'a str, SecretRef), Problem> {
    let role = role_of(state, role)?;
    let at = SecretRef::parse(reference).map_err(|e| Problem::Reference(reference.into(), e))?;
    Ok((role, at))
}

/// The first of the planned jobs' `secrets:` this instance can't read.
pub fn check(state: &AppState, jobs: &[PlannedJob]) -> Result<(), String> {
    for job in jobs {
        for w in of_job(job) {
            if let Err(p) = target(state, &w.reference, w.role.as_deref()) {
                let hint = if matches!(p, Problem::NoRole) { "; add `role:`" } else { "" };
                return Err(format!("jobs.{}.secrets.{}: {p}{hint}", job.key, w.name));
            }
        }
    }
    Ok(())
}

/// The values, masked; a [`JobProblem`] says why there are none. It runs while a
/// runner waits for its jobs, so for a bounded time.
pub async fn read(state: &AppState, job: &JobFacts<'_>, wanted: &[Wanted]) -> anyhow::Result<Vec<Var>> {
    let Some(first) = wanted.first() else { return Ok(Vec::new()) };
    let problem = |w: &Wanted, p: Problem| JobProblem(format!("{}: {p}", w.name));
    let store = state.secret_storage.as_ref().ok_or_else(|| problem(first, Problem::NoSecretStorage))?;
    let mut by_role: BTreeMap<&str, Vec<(&Wanted, SecretRef)>> = BTreeMap::new();
    for w in wanted {
        let (role, at) = target(state, &w.reference, w.role.as_deref()).map_err(|p| problem(w, p))?;
        by_role.entry(role).or_default().push((w, at));
    }
    let reading = async {
        let jwt = &job.token_for(state, &store.config().ci_audience).await?;
        let read = by_role.into_iter().map(|(role, wanted)| async move {
            let refs: Vec<&SecretRef> = wanted.iter().map(|(_, r)| r).collect();
            let (values, session) = store.read_as_job(role, jwt, &refs).await.map_err(|e| {
                let names: Vec<&str> = wanted.iter().map(|(w, _)| w.name.as_str()).collect();
                JobProblem(format!("reading {} from the secret storage with the role `{role}`: {e}", names.join(", ")))
            })?;
            if let Some(session) = session {
                crate::ci::leases::keep(state, job.job_id, session).await?;
            }
            let var = |((w, _), value): (&(&Wanted, SecretRef), String)| Var { key: w.name.clone(), value, masked: true, file: w.file };
            anyhow::Ok(wanted.iter().zip(values).map(var).collect::<Vec<_>>())
        });
        anyhow::Ok(futures::future::try_join_all(read).await?.concat())
    };
    store.in_time(reading).await.map_err(|e: anyhow::Error| match e.downcast::<SecretStorageError>() {
        // the job's log says it
        Ok(e) => JobProblem(e.to_string()).into(),
        Err(e) => e,
    })
}
